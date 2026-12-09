#if DEBUG
import ConnektClient
import SwiftUI

/// Only the test runner supplies these launch variables. Normal launches use the demo.
struct FileLabView: View {
    let url: String
    let run: String
    let dual: Bool
    @State private var status = "Connecting..."

    static func fromLaunchEnvironment() -> Self? {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["CONNEKT_LAB_URL"], URL(string: url)?.scheme == "ws",
              let run = env["CONNEKT_LAB_RUN"], UUID(uuidString: run) != nil else { return nil }
        return Self(url: url, run: run, dual: env["CONNEKT_LAB_DUAL"] == "1")
    }

    var body: some View {
        VStack(spacing: 12) {
            Text("Connekt File Lab").font(.title.bold())
            Text(status)
        }.task {
            var config = ConnektConfig()
            config.appId = run
            config.transports = dual ? [.usb, .lan] : [.lan]
            config.pairing = PairingConfig(mode: .optional)
            config.lan = LanConfig(url: url)
            config.advanced.enableLanDiscovery = false
            config.advanced.rememberLastLanUrl = false
            let client = ConnektClient(config: config)
            let lab = FileLab(run: run)
            let channel = client.channel("lab.files")
            let files = channel.onFile { file in try await lab.receive(file) }
            let requests = client.channel("lab.control").onRequest { [weak client] request in
                guard request.src == Target.pc else { return .of("denied") }
                if request.payload.text == "connection", let info = client?.connection {
                    return .of([info.status, info.active ?? "-", info.blocked.joined(separator: ",")].joined(separator: "/"))
                }
                return try await lab.command(request.payload.text, channel: channel)
            }
            let deadline = Task {
                try await Task.sleep(nanoseconds: 300_000_000_000)
                await lab.cleanup()
                client.stop()
            }
            client.start()
            let previousIdleSetting = UIApplication.shared.isIdleTimerDisabled
            UIApplication.shared.isIdleTimerDisabled = true
            defer {
                deadline.cancel()
                files.cancel()
                requests.cancel()
                client.stop()
                UIApplication.shared.isIdleTimerDisabled = previousIdleSetting
            }
            for await state in client.stateStream {
                status = client.isConnected ? "Connected" : String(describing: state)
                if await lab.finished { break }
            }
            await lab.cleanup()
            status = "Finished"
        }
    }
}

// No remote path or read-by-name command. Only return files saved by this run.
private actor FileLab {
    let run: String
    private var saved: [String: URL] = [:]
    private var paths: [String: [String: Int64]] = [:]
    private let folder: URL
    private(set) var finished = false
    private let limit: Int64 = 64 * 1024 * 1024

    init(run: String) {
        self.run = run
        folder = FileManager.default.temporaryDirectory.appendingPathComponent(run, isDirectory: true)
    }

    func receive(_ file: IncomingFile) async throws {
        guard !finished, file.src == Target.pc, file.meta["run"] == run,
              let mode = file.meta["mode"], file.name == run + "-" + mode + ".bin",
              saved[mode] == nil else { return await file.reject() }
        switch mode {
        case "private":
            saved[mode] = try await file.save(maxBytes: limit)
        case "dual", "drop-wifi":
            saved[mode] = try await file.saveTo(folder, maxBytes: limit) { p in
                guard p.stage == .saved else { return }
                Task { await self.recordPaths(mode, p) }
            }
        case "directory", "cancel":
            saved[mode] = try await file.saveTo(folder, maxBytes: limit)
        case "exact":
            saved[mode] = try await file.saveAs(folder.appendingPathComponent("exact.bin"), maxBytes: limit)
        default:
            await file.reject("Test refusal")
        }
    }

    private func recordPaths(_ mode: String, _ p: FileProgress) {
        paths[mode] = ["usb": p.byPath["usb"]?.bytes ?? 0, "lan": p.byPath["lan"]?.bytes ?? 0,
                       "resumed": p.resumedBytes]
    }

    func command(_ operation: String, channel: ConnektChannel) async throws -> Payload {
        switch operation {
        case "ping": return .of("ok")
        case "paths-dual": return try .json(paths["dual"] ?? [:])
        case "finish":
            await cleanup()
            return .of("done")
        case "check-cancel":
            let names = try FileManager.default.contentsOfDirectory(atPath: folder.path)
            let partial = names.contains { $0.hasSuffix(".part") || $0 == run + "-cancel.bin" }
            return .of(saved["cancel"] == nil && !partial ? "clean" : "partial")
        default:
            guard let file = saved[operation] else { return .of("pending") }
            let receipt = try await channel.sendFile(file, options: .init(meta: ["run": run]))
            return .of(receipt.sha256)
        }
    }

    func cleanup() async {
        finished = true
        for url in saved.values { try? FileManager.default.removeItem(at: url) }
        saved.removeAll()
        try? FileManager.default.removeItem(at: folder)
    }
}
#endif

#if DEBUG
/// Isolated launch mode for tools/check/paired-ios.py --iphone. Reports only this test's status.
struct PairLabView: View {
    let run: String
    let stage: String
    @State private var message = "Connecting\u{2026}"

    static func fromLaunchEnvironment() -> Self? {
        let env = ProcessInfo.processInfo.environment
        guard let run = env["CONNEKT_LAB_PAIR_RUN"], UUID(uuidString: run) != nil,
              let stage = env["CONNEKT_LAB_PAIR_STAGE"], ["enroll", "denied", "reopen"].contains(stage) else { return nil }
        return Self(run: run, stage: stage)
    }

    private var wifi: String {
        var interfaces: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&interfaces) == 0, let first = interfaces else { return "" }
        defer { freeifaddrs(first) }
        for p in sequence(first: first, next: { $0.pointee.ifa_next }) {
            guard String(cString: p.pointee.ifa_name) == "en0", let addr = p.pointee.ifa_addr,
                  addr.pointee.sa_family == AF_INET else { continue }
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            if getnameinfo(addr, socklen_t(addr.pointee.sa_len), &host, socklen_t(host.count),
                           nil, 0, NI_NUMERICHOST) == 0 { return String(cString: host) }
        }
        return ""
    }

    var body: some View {
        Text(message).task { @MainActor in
            var config = ConnektConfig()
            config.appId = "dev.connekt.test.ios-hardware"
            let client = ConnektClient(config: config)
            let destination = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
                .appendingPathComponent("ConnektPairLab.json")
            @MainActor func report(_ step: String) {
                message = step
                let state = client.connection
                let payload: [String: Any] = ["run": run, "stage": stage, "step": step,
                    "active": state.active ?? "", "standby": state.standby, "reason": state.reason,
                    "wifi": wifi, "paired": client.transports.pairedHubIds().count]
                try? JSONSerialization.data(withJSONObject: payload).write(to: destination, options: .atomic)
            }
            @MainActor func wait(_ step: String, until allowed: () -> Bool) async throws {
                for _ in 0..<180 {
                    if allowed() { return }
                    report(step)
                    try await Task.sleep(nanoseconds: 500_000_000)
                }
                throw URLError(.timedOut)
            }

            let previous = UIApplication.shared.isIdleTimerDisabled
            UIApplication.shared.isIdleTimerDisabled = true
            defer {
                UIApplication.shared.isIdleTimerDisabled = previous
                client.stop()
            }
            do {
                if stage == "enroll" || stage == "denied" {
                    for id in client.transports.pairedHubIds() { _ = client.transports.forgetHub(id) }
                } else if client.transports.pairedHubIds().count != 1 {
                    report("lost-saved-pairing")
                    return
                }
                client.start()
                if stage == "denied" {
                    try await wait("waiting-for-USB") {
                        client.connection.active == "usbmux" && client.transports.pairedHubIds().count == 1
                    }
                    let challenge = UUID().uuidString
                    let reply = try await client.channel("proof").request(challenge)
                    guard reply.text == challenge else { report("wrong-echo"); return }
                    // Give browsing and direct connection attempts time to report the OS decision.
                    for _ in 0..<12 {
                        if client.connection.reason == "LOCAL_NETWORK_PERMISSION_DENIED" { break }
                        try await Task.sleep(nanoseconds: 500_000_000)
                    }
                    guard client.connection.active == "usbmux" && client.connection.standby.isEmpty else {
                        report("failed: Wi-Fi was available"); return
                    }
                    report("usb-echo-wireless-blocked")
                    return
                }
                if stage == "enroll" {
                    try await wait("waiting-for-USB-and-Wi-Fi") {
                        client.connection.active == "usbmux" && client.connection.standby.contains("lan")
                    }
                    report("unplug")
                }
                try await wait(stage == "enroll" ? "unplug" : "finding-paired-Hub") {
                    client.connection.active == "lan"
                }
                let challenge = UUID().uuidString
                let reply = try await client.channel("proof").request(challenge)
                guard reply.text == challenge else { report("wrong-echo"); return }
                if stage == "reopen" {
                    guard let id = client.transports.pairedHubIds().first, client.transports.forgetHub(id) else {
                        report("forget-failed"); return
                    }
                    try await wait("forgetting") { client.connection.active == nil }
                }
                report(stage == "enroll" ? "wireless-echo" : "wireless-echo-and-forgot")
            } catch {
                report("failed: " + error.localizedDescription)
            }
        }
    }
}
#endif
