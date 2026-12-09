import SwiftUI
import UIKit
import ConnektClient

// MARK: - Bench Tab (Throughput + Live Events, Parity with Android DataStreamTab)

struct BenchTabView: View {
    @EnvironmentObject private var store: DemoStore
    @Environment(\.connekt) private var c

    private let sizesKb = [256, 1024, 4096]
    private let sizeLabels = ["256 KB", "1 MB", "4 MB"]

    @State private var benchTarget: String = Target.pc
    @State private var sizeIndex: Int = 1
    @State private var continuousMode: Int = 1 // 0 = Single, 1 = Continuous
    @State private var dirIndex: Int = 0 // 0 = Upload, 1 = Round-trip
    @State private var rateSlider: Double = 20

    var body: some View {
        ScrollView {
            VStack(spacing: 12) {
                SegmentedControl(options: ["Throughput", "Live Events"], selectedIndex: store.benchTab) { next in
                    if next != store.benchTab {
                        if next == 0 { store.stopLiveEvents() } else { store.stopContinuousBenchmark() }
                        store.benchTab = next
                        store.broadcastNavSync(tab: .bench, scene: .home, benchMode: next)
                    }
                }

                if store.benchTab == 0 {
                    throughputContent
                } else {
                    liveEventsContent
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 10)
            .padding(.bottom, 24)
        }
        .background(c.bg)
        .onAppear {
            rateSlider = Double(store.streamRateHz)
        }
    }

    @ViewBuilder
    private var throughputContent: some View {
        let inb = store.inboundBench
        let cont = store.continuousBench
        if inb.active && !cont.running {
            AppCard {
                HStack(spacing: 8) {
                    StatusDot(color: c.accent, size: 8, pulse: true)
                    Text("RECEIVING FROM \(inb.fromLabel.uppercased())")
                        .font(ConnektFont.tag)
                        .foregroundColor(c.accentText)
                    Spacer()
                    Tag(text: inb.crcOk ? "CRC32 OK" : "MISMATCH", tone: inb.crcOk ? .success : .danger)
                }
                Spacer().frame(height: 12)
                HStack(alignment: .lastTextBaseline, spacing: 6) {
                    Text(String(format: "%.1f", inb.currentMbps))
                        .font(ConnektFont.display)
                        .monospacedDigit()
                        .foregroundColor(c.text1)
                    Text("MB/s")
                        .font(ConnektFont.label)
                        .foregroundColor(c.text3)
                }
                Spacer().frame(height: 10)
                HStack {
                    StatColumn(label: "Avg", value: String(format: "%.1f MB/s", inb.avgMbps))
                    StatColumn(label: "Received", value: formatBytes(inb.totalBytes))
                    StatColumn(label: "Packets", value: "\(inb.packets)")
                }
                if inb.samples.count >= 2 {
                    Spacer().frame(height: 12)
                    SparklineChartView(samples: inb.samples)
                        .frame(height: 86)
                }
            }
        } else {
            AppCard {
                CardHeader(title: "Throughput test", subtitle: "CRC32-verified speed over active USB or LAN link.")
                Spacer().frame(height: 12)

                FieldLabel("Target")
                Spacer().frame(height: 6)
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        Chip(label: "PC Hub", systemImage: "desktopcomputer", selected: benchTarget == Target.pc) {
                            benchTarget = Target.pc
                        }
                        ForEach(store.otherPeers, id: \.peerId) { p in
                            Chip(
                                label: store.displayName(for: p.peerId, fallback: p.appName),
                                platformIcon: p.platform,
                                selected: benchTarget == p.peerId
                            ) {
                                benchTarget = p.peerId
                            }
                        }
                    }
                }

                Spacer().frame(height: 12)
                FieldLabel("Packet size")
                Spacer().frame(height: 6)
                SegmentedControl(options: sizeLabels, selectedIndex: sizeIndex, mono: true) { idx in
                    if !cont.running { sizeIndex = idx }
                }

                Spacer().frame(height: 12)
                FieldLabel("Mode")
                Spacer().frame(height: 6)
                SegmentedControl(options: ["Single", "Continuous"], selectedIndex: continuousMode) { idx in
                    if !cont.running { continuousMode = idx }
                }

                Spacer().frame(height: 12)
                FieldLabel("Direction")
                Spacer().frame(height: 6)
                SegmentedControl(options: ["Upload", "Round-trip"], selectedIndex: dirIndex) { idx in
                    if !cont.running { dirIndex = idx }
                }

                Spacer().frame(height: 16)
                let mode = BenchmarkMode(rawValue: dirIndex) ?? .upload
                if cont.running {
                    SecondaryButton(title: "Stop Continuous Test", systemImage: "stop.fill", danger: true) {
                        store.stopContinuousBenchmark()
                    }
                } else if continuousMode == 1 {
                    PrimaryButton(title: "Start Continuous (\(sizeLabels[sizeIndex]))", systemImage: "bolt.fill", enabled: !store.benchRunning) {
                        store.startContinuousBenchmark(target: benchTarget, sizeKb: sizesKb[sizeIndex], mode: mode)
                    }
                } else {
                    PrimaryButton(
                        title: store.benchRunning ? "Running..." : "Run Single (\(sizeLabels[sizeIndex]))",
                        systemImage: "bolt.fill",
                        enabled: !store.benchRunning
                    ) {
                        Task { await store.runSingleBenchmark(target: benchTarget, sizeKb: sizesKb[sizeIndex], mode: mode) }
                    }
                }
            }

            if cont.running || cont.iterations > 0 {
                AppCard {
                    HStack {
                        Overline(cont.running ? "Live throughput" : "Last continuous run")
                        Spacer()
                        Tag(text: cont.verified ? "CRC32 OK" : "FAIL", tone: cont.verified ? .success : .danger)
                    }
                    Spacer().frame(height: 10)
                    HStack(alignment: .lastTextBaseline, spacing: 6) {
                        Text(String(format: "%.1f", cont.currentMbps))
                            .font(ConnektFont.display)
                            .monospacedDigit()
                            .foregroundColor(c.text1)
                        Text("MB/s")
                            .font(ConnektFont.label)
                            .foregroundColor(c.text3)
                    }
                    Spacer().frame(height: 10)
                    HStack {
                        StatColumn(label: "Avg", value: String(format: "%.1f MB/s", cont.avgMbps))
                        StatColumn(label: "RTT", value: String(format: "%.1f ms", cont.lastRttMs))
                        StatColumn(label: "Total", value: formatBytes(cont.totalBytes))
                    }
                    if cont.samples.count >= 2 {
                        Spacer().frame(height: 12)
                        SparklineChartView(samples: cont.samples)
                            .frame(height: 86)
                    }
                }
            }

            if !store.benchHistory.isEmpty {
                AppCard {
                    CardHeader(title: "Recent runs")
                    Spacer().frame(height: 10)
                    VStack(spacing: 6) {
                        ForEach(store.benchHistory.prefix(6)) { r in
                            HStack(spacing: 8) {
                                Tag(text: r.verified ? "OK" : "ERR", tone: r.verified ? .success : .danger)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(String(format: "%.1f MB/s \u{00B7} %d KB %@ -> %@", r.mbPerSec, r.sizeKb, r.mode.label, r.target))
                                        .font(ConnektFont.monoSm)
                                        .foregroundColor(c.text1)
                                        .lineLimit(1)
                                    Text(String(format: "%.1f ms \u{00B7} crc=%@ \u{00B7} %@", r.elapsedMs, r.crc32, r.transport.uppercased()))
                                        .font(ConnektFont.monoXs)
                                        .foregroundColor(c.text3)
                                        .lineLimit(1)
                                }
                                Spacer()
                            }
                            .padding(8)
                            .background(c.surface2)
                            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private var liveEventsContent: some View {
        let rx = store.liveEventsRx
        AppCard {
            CardHeader(title: "Live event emitter", subtitle: "Send live_events to the selected target with postTo().")
            Spacer().frame(height: 12)

            FieldLabel("Target")
            Spacer().frame(height: 6)
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    Chip(label: "PC Hub", systemImage: "desktopcomputer", selected: store.streamTarget == Target.pc) {
                        store.streamTarget = Target.pc
                    }
                    Chip(label: "All *", systemImage: "antenna.radiowaves.left.and.right", selected: store.streamTarget == Target.all) {
                        store.streamTarget = Target.all
                    }
                    ForEach(store.otherPeers, id: \.peerId) { p in
                        Chip(
                            label: store.displayName(for: p.peerId, fallback: p.appName),
                            platformIcon: p.platform,
                            selected: store.streamTarget == p.peerId
                        ) {
                            store.streamTarget = p.peerId
                        }
                    }
                }
            }

            Spacer().frame(height: 12)
            HStack {
                FieldLabel("Rate")
                Spacer()
                Text("\(Int(rateSlider)) msg/s")
                    .font(ConnektFont.monoSm)
                    .foregroundColor(c.accentText)
            }
            Slider(value: $rateSlider, in: 1...60, step: 1) { _ in
                store.streamRateHz = Int(rateSlider)
            }
            .tint(c.accent)

            Spacer().frame(height: 10)
            if store.streamRunning {
                SecondaryButton(title: "Stop Stream (sent \(store.streamSentCount))", systemImage: "stop.fill", danger: true) {
                    store.stopLiveEvents()
                }
            } else {
                PrimaryButton(title: "Start Live Events (\(Int(rateSlider)) Hz)", systemImage: "antenna.radiowaves.left.and.right") {
                    store.startLiveEvents(rateHz: Int(rateSlider), target: store.streamTarget)
                }
            }
        }

        AppCard {
            HStack {
                CardHeader(title: "Live RX / TX stats")
                if rx.active { Tag(text: "LIVE", tone: .success) }
            }
            Spacer().frame(height: 10)
            HStack {
                StatColumn(label: "Sent", value: "\(store.streamSentCount)")
                StatColumn(label: "Received", value: "\(rx.total)")
                StatColumn(label: "RX Rate", value: String(format: "%.1f Hz", rx.rateHz))
            }
        }
    }
}

private struct SparklineChartView: View {
    let samples: [Double]
    @Environment(\.connekt) private var c

    var body: some View {
        Canvas { ctx, sz in
            guard samples.count >= 2 else { return }
            let maxVal = max(samples.max() ?? 1.0, 1.0) * 1.15
            let stepX = sz.width / CGFloat(samples.count - 1)

            var line = Path()
            var fill = Path()
            for (i, v) in samples.enumerated() {
                let x = CGFloat(i) * stepX
                let y = sz.height - CGFloat(v / maxVal) * (sz.height - 8) - 4
                let pt = CGPoint(x: x, y: y)
                if i == 0 {
                    line.move(to: pt)
                    fill.move(to: CGPoint(x: x, y: sz.height))
                    fill.addLine(to: pt)
                } else {
                    line.addLine(to: pt)
                    fill.addLine(to: pt)
                }
            }
            fill.addLine(to: CGPoint(x: sz.width, y: sz.height))
            fill.closeSubpath()

            ctx.fill(
                fill,
                with: .linearGradient(
                    Gradient(colors: [c.accent.opacity(0.28), c.accent.opacity(0.02)]),
                    startPoint: .zero,
                    endPoint: CGPoint(x: 0, y: sz.height)
                )
            )
            ctx.stroke(line, with: .color(c.accent), style: StrokeStyle(lineWidth: 2, lineCap: .round, lineJoin: .round))
        }
        .background(c.surface2)
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).stroke(c.borderSubtle, lineWidth: 1))
    }
}

// MARK: - API Tab (5 Languages Synced Across Devices, 1:1 Parity with Android PlaygroundTab)

private struct ApiEntryItem: Identifiable {
    var id: String { signature }
    let signature: String
    let summary: String
}

private struct ApiSnippetSection: Identifiable {
    let id: Int
    let title: String
    let subtitle: String
    let entries: [[ApiEntryItem]] // [Swift, Kotlin, TypeScript, Python, Rust]
    let snippets: [String]        // [Swift, Kotlin, TypeScript, Python, Rust]
}

private let apiShortLabels = ["Swift", "Kotlin", "TS", "Python", "Rust"]

private let apiSections: [ApiSnippetSection] = [
    ApiSnippetSection(
        id: 1,
        title: "1. Connection & Lifecycle",
        subtitle: "Create a Hub in a desktop app or connect a Client from a phone or browser",
        entries: [
            // Swift
            [
                ApiEntryItem(signature: "ConnektClient.start()", summary: "Connect over USB without requesting local network access."),
                ApiEntryItem(signature: "ConnektClient.stateStream / ConnektClient.peersStream", summary: "Watch connection status and device changes."),
                ApiEntryItem(signature: "ConnektClient.transports.connectLan(wsUrl)", summary: "Attach optional LAN WebSocket link for seamless USB-unplug failover."),
            ],
            // Kotlin
            [
                ApiEntryItem(signature: "ConnektClient.init(context) { ... }", summary: "Android connects automatically. Call init in Application.onCreate() to customize the connection."),
                ApiEntryItem(signature: "ConnektClient.state / ConnektClient.peers", summary: "Follow the connection status and list of connected apps."),
                ApiEntryItem(signature: "ConnektClient.transports.connectLan(wsUrl)", summary: "Attach optional LAN WebSocket link for USB failover."),
            ],
            // TS
            [
                ApiEntryItem(signature: "await ConnektHub.create()", summary: "Create a Hub in the Node.js app with @connekt/hub."),
                ApiEntryItem(signature: "hub.clients / await hub.waitForClient()", summary: "List online Clients or wait for a matching app or tab."),
                ApiEntryItem(signature: "await ConnektClient.connect({ lan: { url } })", summary: "Join the Hub from a browser with @connekt/client."),
                ApiEntryItem(signature: "await hub.close()", summary: "Close the Hub when the app exits."),
            ],
            // Python
            [
                ApiEntryItem(signature: "with ConnektHub.create() as hub:", summary: "Create a Hub for this Python application."),
                ApiEntryItem(signature: "hub.clients / hub.wait_for_client()", summary: "List online Clients or wait for a matching app or tab."),
            ],
            // Rust
            [
                ApiEntryItem(signature: "ConnektHub::create().await?", summary: "Start an embedded Hub for Android and iOS over USB."),
                ApiEntryItem(signature: "hub.list_peers().await", summary: "Includes reconnecting devices. Check transports before choosing a device."),
                ApiEntryItem(signature: "hub.subscribe_events() / hub.close().await", summary: "Observe PeerOnline/Updated/Offline events and drain cleanly on shutdown."),
            ],
        ],
        snippets: [
            """
            import ConnektClient

            ConnektClient.start()
            let peers = ConnektClient.peers
            """,
            """
            import dev.mobra.connekt.ConnektClient
            import dev.mobra.connekt.Payload
            import dev.mobra.connekt.Target

            // Application.onCreate()
            ConnektClient.init(this) {
                appName = "Luna"
            }

            val peers = ConnektClient.peers.value
            """,
            """
            import { ConnektHub, Target } from "@connekt/hub";

            const hub = await ConnektHub.create();
            try {
              const client = await hub.waitForClient();
              console.log(client.appName);
              // Run the following examples here.
            } finally {
              await hub.close();
            }
            """,
            """
            from connekt_hub import ConnektHub, Target

            with ConnektHub.create() as hub:
                client = hub.wait_for_client()
                print(client.app_name)
                # Run the following examples inside this block.
            """,
            """
            use connekt_hub::ConnektHub;

            let hub = ConnektHub::create().await?;
            println!("Known devices: {}", hub.list_peers().await.len());
            """,
        ]
    ),
    ApiSnippetSection(
        id: 2,
        title: "2. Messaging (Send & Subscribe)",
        subtitle: "Send a message or listen for new ones on a channel",
        entries: [
            // Swift
            [
                ApiEntryItem(signature: "try await channel(ch).send(data)", summary: "Send to the PC."),
                ApiEntryItem(signature: "try await channel(ch).sendTo(to, data)", summary: "Send to one Client or a list of Client IDs."),
                ApiEntryItem(signature: "try await channel(ch).broadcast(data)", summary: "Send to everyone."),
                ApiEntryItem(signature: "channel(ch).post(data) / postTo(to, data)", summary: "Return immediately. False means the message was not queued."),
                ApiEntryItem(signature: "channel(ch).onMessage { msg in ... }", summary: "Subscribe to incoming channel messages; returns cancellable Subscription."),
            ],
            // Kotlin
            [
                ApiEntryItem(signature: "channel(ch).send(data)", summary: "Send to the PC."),
                ApiEntryItem(signature: "channel(ch).sendTo(to, data)", summary: "Send to one Client or a list of Client IDs."),
                ApiEntryItem(signature: "channel(ch).broadcast(data)", summary: "Send to everyone."),
                ApiEntryItem(signature: "channel(ch).post(data) / postTo(to, data)", summary: "Return immediately. False means the message was not queued."),
                ApiEntryItem(signature: "channel(ch).onMessage { msg -> ... }", summary: "Subscribe to a named channel; call sub.cancel() to unsubscribe."),
            ],
            // TS
            [
                ApiEntryItem(signature: "await hub.channel(ch).sendTo(to, data)", summary: "Send to one Client or a list of Client IDs."),
                ApiEntryItem(signature: "await hub.channel(ch).broadcast(data)", summary: "Send to all devices. Returns the number queued."),
                ApiEntryItem(signature: "hub.channel(ch).onMessage(cb)", summary: "Subscribe to incoming messages (isolated per listener); returns Subscription."),
                ApiEntryItem(signature: "sub.cancel()", summary: "Unsubscribe immediately and release the listener."),
            ],
            // Python
            [
                ApiEntryItem(signature: "hub.channel(ch).send_to(to, data)", summary: "Send to one Client or a list of Client IDs."),
                ApiEntryItem(signature: "hub.channel(ch).broadcast(data)", summary: "Send to all devices. Returns the number queued."),
                ApiEntryItem(signature: "hub.channel(ch).on_message(cb)", summary: "Subscribe to incoming messages; returns cancellable Subscription."),
                ApiEntryItem(signature: "sub.cancel()", summary: "Cancel subscription cleanly."),
            ],
            // Rust
            [
                ApiEntryItem(signature: "hub.channel(ch).send_to(to, data).await?", summary: "Send to one Client or a list of Client IDs."),
                ApiEntryItem(signature: "hub.channel(ch).broadcast(data).await?", summary: "Send to all devices. Returns the number queued."),
                ApiEntryItem(signature: "hub.channel(ch).on_message(handler).await", summary: "Add a message listener. Listeners run in order on each channel."),
                ApiEntryItem(signature: "hub.clear_message_handlers(ch).await", summary: "Remove all message listeners for this channel."),
            ],
        ],
        snippets: [
            """
            // Subscribe & broadcast
            let sub = ConnektClient.channel("chat").onMessage { msg in
                print(msg.src, msg.text)
            }

            try await ConnektClient.channel("chat").broadcast("hello")
            // Call sub.cancel() when you stop listening.
            """,
            """
            // Subscribe & broadcast
            val sub = ConnektClient.channel("chat").onMessage { msg ->
                println("${msg.src}: ${msg.text}")
            }

            ConnektClient.channel("chat").broadcast("hello")
            // Call sub.cancel() when you stop listening.
            """,
            """
            const chat = hub.channel("chat");
            const sub = chat.onMessage(msg => console.log(msg.src, msg.text));
            await chat.broadcast("hello");
            // Call sub.cancel() when you stop listening.
            """,
            """
            chat = hub.channel("chat")
            sub = chat.on_message(lambda m: print(m.src, m.text))
            chat.broadcast("hello")
            # Call sub.cancel() when you stop listening.
            """,
            """
            hub.channel("chat").on_message(|msg| {
                println!("{}: {:?}", msg.src, msg.payload);
            }).await;
            hub.channel("chat").broadcast("hello").await?;
            """,
        ]
    ),
    ApiSnippetSection(
        id: 3,
        title: "3. Request / Reply RPC",
        subtitle: "Ask one device for a reply and set a time limit",
        entries: [
            // Swift
            [
                ApiEntryItem(signature: "try await channel(ch).request(data)", summary: "Ask the PC for a reply."),
                ApiEntryItem(signature: "try await channel(ch).requestTo(to, data, timeoutMs: 5_000)", summary: "Ask one device for a reply."),
                ApiEntryItem(signature: "channel(ch).onRequest { req in ... }", summary: "Reply to a request from the Hub or another Client."),
            ],
            // Kotlin
            [
                ApiEntryItem(signature: "channel(ch).request(data)", summary: "Ask the PC for a reply."),
                ApiEntryItem(signature: "channel(ch).requestTo(to, data, timeoutMs = 5_000)", summary: "Ask one device for a reply."),
                ApiEntryItem(signature: "channel(ch).onRequest { req -> Payload }", summary: "Register RPC handler; thrown exceptions return structured ERR."),
            ],
            // TS
            [
                ApiEntryItem(signature: "await hub.channel(ch).requestTo(to, data, timeoutMs?)", summary: "Await Payload reply with .text, .bytes, and .json() helpers."),
                ApiEntryItem(signature: "hub.channel(ch).onRequest(async (req) => ...)", summary: "Reply to a request from a connected Client."),
            ],
            // Python
            [
                ApiEntryItem(signature: "hub.channel(ch).request_to(to, data, timeout_ms=3000)", summary: "Synchronous RPC returning Payload (.text / .bytes / .json())."),
                ApiEntryItem(signature: "hub.channel(ch).on_request(handler)", summary: "Reply to a request from a connected Client."),
            ],
            // Rust
            [
                ApiEntryItem(signature: "hub.channel(ch).request_to(peer_id, bytes, Duration::from_secs(3)).await?", summary: "Multiplexed RPC returning Bytes with automatic req_id correlation."),
                ApiEntryItem(signature: "hub.channel(ch).on_request(handler).await", summary: "Reply to requests in Rust."),
            ],
        ],
        snippets: [
            """
            // Enable demo replies on the PC before calling echo.
            ConnektClient.channel("echo").onRequest { req in
                Payload.of("echo:\\(req.text)")
            }

            let reply = try await ConnektClient.channel("echo")
                .requestTo(Target.pc, "ping", timeoutMs: 3000)
            print(reply.text)
            """,
            """
            // Enable demo replies on the PC before calling echo.
            ConnektClient.channel("echo").onRequest { req ->
                Payload.of("echo:${req.text}")
            }

            val reply = ConnektClient.channel("echo")
                .requestTo(Target.PC, "ping", timeoutMs = 3000)
            println(reply.text)
            """,
            """
            const reply = await client.channel("echo").request("ping", 3000);
            console.log(reply.text);
            """,
            """
            reply = client.channel("echo").request("ping", timeout_ms=3000)
            print(reply.text)
            """,
            """
            use std::time::Duration;

            let peer = hub.list_peers().await.into_iter()
                .find(|p| !p.transports.is_empty())
                .ok_or("Connect a device first")?;
            let reply = hub.channel("echo")
                .request_to(&peer.peer_id, "ping", Duration::from_secs(3))
                .await?;
            println!("{reply:?}");
            """,
        ]
    ),
    ApiSnippetSection(
        id: 4,
        title: "4. Binary Streaming",
        subtitle: "Send files in chunks and reject unwanted transfers before reading them",
        entries: [
            // Swift
            [
                ApiEntryItem(signature: "try await channel(ch).openStream(to: Target.pc, meta: ...)", summary: "Open outbound stream with atomic tryWrite and writeFrom(fileURL:)."),
                ApiEntryItem(signature: "channel(ch).onStream { stream in for try await chunk in stream.chunks { ... } }", summary: "Consume bounded AsyncThrowingStream of Payload chunks."),
                ApiEntryItem(signature: "stream.reject(reason:) / stream.cancel(reason:)", summary: "Reject unwanted streams or abort active reads with .streamCancelled."),
            ],
            // Kotlin
            [
                ApiEntryItem(signature: "channel(ch).openStream(to, meta)", summary: "Send a stream to one Client, a list of Clients or Target.ALL."),
                ApiEntryItem(signature: "channel(ch).onStream { stream -> stream.chunks.collect { ... } }", summary: "Inspect stream.meta once on OPEN, then collect stream.chunks."),
                ApiEntryItem(signature: "stream.reject(reason) / stream.cancel(reason)", summary: "Early-reject by metadata or abort active transfer cleanly."),
            ],
            // TS
            [
                ApiEntryItem(signature: "const out = hub.channel(ch).openStream(to, meta?)", summary: "Open a writer. If tryWrite returns false, it queued no bytes."),
                ApiEntryItem(signature: "hub.channel(ch).onStream(async (stream) => ...)", summary: "Async-iterate chunks with 16 MiB / 4096-chunk bounded receive buffer."),
                ApiEntryItem(signature: "stream.reject(reason) / stream.cancel(reason)", summary: "Abort incoming stream early based on metadata or consumer stop."),
            ],
            // Python
            [
                ApiEntryItem(signature: "with hub.channel(ch).open_stream(to, meta) as s:", summary: "Context-managed writer that sends EOF cleanly on exit."),
                ApiEntryItem(signature: "hub.channel(ch).on_stream(handler)", summary: "Iterate raw chunk Payloads lazily (isolated 16 MiB / 256-chunk buffer per stream)."),
                ApiEntryItem(signature: "stream.reject(reason) / stream.cancel(reason)", summary: "Reject or cancel incoming stream without blocking other streams or RPCs."),
            ],
            // Rust
            [
                ApiEntryItem(signature: "hub.channel(ch).open_stream(dst, meta).await?", summary: "Open cancel-safe outbound binary stream with 64 KiB auto-chunking."),
                ApiEntryItem(signature: "hub.channel(ch).on_stream(handler).await", summary: "Receive zero-JSON binary chunks with bounded backpressure."),
                ApiEntryItem(signature: "stream.reject(reason).await", summary: "Decline an incoming stream and send the reason to the sender."),
            ],
        ],
        snippets: [
            """
            let meta = ["filename": "hello.txt", "size": "5"]
            let out = try await ConnektClient.channel("file_drop")
                .openStream(to: Target.all, meta: meta)
            do {
                try await out.write("hello")
                out.close()
            } catch {
                out.abort()
                throw error
            }
            """,
            """
            val meta = mapOf("filename" to "hello.txt", "size" to "5")
            val out = ConnektClient.channel("file_drop")
                .openStream(to = Target.ALL, meta = meta)
            try {
                out.write("hello")
                out.close()
            } catch (error: Throwable) {
                out.abort()
                throw error
            }
            """,
            """
            const out = hub.channel("file_drop").openStream(Target.ALL, {
              filename: "hello.txt", size: "5"
            });
            try {
              await out.write("hello");
              out.close();
            } catch (error) {
              out.abort("Upload failed");
              throw error;
            }
            """,
            """
            meta = {"filename": "hello.txt", "size": "5"}
            with hub.channel("file_drop").open_stream(Target.ALL, meta) as out:
                out.write(b"hello")
            """,
            """
            let meta = connekt_hub::StreamMeta::from([
                ("filename".into(), "hello.txt".into()),
                ("size".into(), "5".into()),
            ]);
            let out = hub.channel("file_drop").open_stream("*", meta).await?;
            out.write("hello").await?;
            out.close().await?;
            """,
        ]
    ),
    ApiSnippetSection(
        id: 5,
        title: "5. Routing & Targets",
        subtitle: "Send to one Client, selected Clients or everyone",
        entries: [
            // Swift
            [
                ApiEntryItem(signature: "Target.pc / Target.all", summary: "Use send(data) for the PC and broadcast(data) for everyone."),
                ApiEntryItem(signature: "sendTo([peerA, peerB], data)", summary: "Send one message to the selected devices."),
            ],
            // Kotlin
            [
                ApiEntryItem(signature: "Target.PC / Target.ALL", summary: "Use send(data) for the PC and broadcast(data) for everyone."),
                ApiEntryItem(signature: "sendTo(listOf(peerA, peerB), data)", summary: "Send one message to the selected devices."),
            ],
            // TS
            [
                ApiEntryItem(signature: "client.id / Target.ALL", summary: "Use sendTo(id, data) for one Client or broadcast(data) for everyone."),
                ApiEntryItem(signature: "[peerA, peerB]", summary: "Send to selected Clients."),
            ],
            // Python
            [
                ApiEntryItem(signature: "client.id / Target.ALL", summary: "Use send_to(id, data) for one Client or broadcast(data) for everyone."),
                ApiEntryItem(signature: "[peer_a, peer_b]", summary: "Send to selected Clients."),
            ],
            // Rust
            [
                ApiEntryItem(signature: "peer_id / \"*\"", summary: "Send to one device or broadcast to all."),
                ApiEntryItem(signature: "vec![peer_a, peer_b]", summary: "Send to a list of Client IDs."),
            ],
        ],
        snippets: [
            """
            let chat = ConnektClient.channel("chat")
            let ids = ConnektClient.peers.filter {
                $0.peerId != ConnektClient.peerId && !$0.transports.isEmpty
            }.map { $0.peerId }
            if ids.count >= 2 {
                try await chat.sendTo(ids[0], "one")
                try await chat.sendTo([ids[0], ids[1]], "two")
            }
            try await chat.broadcast("all")
            """,
            """
            val chat = ConnektClient.channel("chat")
            val ids = ConnektClient.peers.value.filter {
                it.peerId != ConnektClient.peerId && it.transports.isNotEmpty()
            }.map { it.peerId }
            if (ids.size >= 2) {
                chat.sendTo(ids[0], "one")
                chat.sendTo(listOf(ids[0], ids[1]), "two")
            }
            chat.broadcast("all")
            """,
            """
            const ids = hub.clients.map(c => c.id);
            if (ids.length < 2) throw new Error("Connect two devices first");
            await hub.channel("chat").sendTo(ids[0], "one");
            await hub.channel("chat").sendTo(ids.slice(0, 2), "two");
            await hub.channel("chat").broadcast("all");
            """,
            """
            ids = [c.id for c in hub.clients]
            if len(ids) < 2:
                raise RuntimeError("Connect two devices first")
            hub.channel("chat").send_to(ids[0], "one")
            hub.channel("chat").send_to(ids[:2], "two")
            hub.channel("chat").broadcast("all")
            """,
            """
            let ids: Vec<String> = hub.list_peers().await.into_iter()
                .filter(|p| !p.transports.is_empty())
                .map(|p| p.peer_id).take(2).collect();
            if ids.len() == 2 {
                let chat = hub.channel("chat");
                chat.send_to(&ids[0], "one").await?;
                chat.send_to(ids, "two").await?;
                chat.broadcast("all").await?;
            }
            """,
        ]
    ),
]

private let apiSyntaxRegex: NSRegularExpression? = try? NSRegularExpression(
    pattern: #"(//[^\n]*|#[^\n]*)|("(?:\\.|[^"\\])*")|\b(val|var|fun|func|const|let|try|await|async|import|from|with|as|def|lambda|mut|use|return|true|false|in)\b|\b(ConnektClient|ConnektHub|Target|Payload|Duration|PeerInfo|Subscription|Bytes)\b|(\.[a-zA-Z_][a-zA-Z0-9_]*)\b"#,
    options: []
)

private func highlightApiCode(_ code: String, isDark: Bool) -> AttributedString {
    let commentColor = isDark ? Color(hex: 0x6E6E79) : Color(hex: 0x82828E)
    let stringColor = isDark ? Color(hex: 0x4ADE80) : Color(hex: 0x15803D)
    let keywordColor = isDark ? Color(hex: 0xC084FC) : Color(hex: 0x7C3AED)
    let typeColor = isDark ? Color(hex: 0xFF8A5B) : Color(hex: 0xC2410C)
    let methodColor = isDark ? Color(hex: 0x60A5FA) : Color(hex: 0x2563EB)
    let baseColor = isDark ? Color(hex: 0xEAEAF0) : Color(hex: 0x18181B)

    var attr = AttributedString(code)
    attr.foregroundColor = baseColor
    attr.font = .custom("JetBrainsMono-Regular", size: 12)

    guard let regex = apiSyntaxRegex else { return attr }
    let nsStr = code as NSString
    let matches = regex.matches(in: code, options: [], range: NSRange(location: 0, length: nsStr.length))
    for match in matches {
        guard let strRange = Range(match.range, in: code),
              let attrRange = Range(strRange, in: attr)
        else { continue }

        if match.range(at: 1).location != NSNotFound {
            attr[attrRange].foregroundColor = commentColor
        } else if match.range(at: 2).location != NSNotFound {
            attr[attrRange].foregroundColor = stringColor
        } else if match.range(at: 3).location != NSNotFound {
            attr[attrRange].foregroundColor = keywordColor
            attr[attrRange].font = .custom("JetBrainsMono-Medium", size: 12)
        } else if match.range(at: 4).location != NSNotFound {
            attr[attrRange].foregroundColor = typeColor
            attr[attrRange].font = .custom("JetBrainsMono-Medium", size: 12)
        } else if match.range(at: 5).location != NSNotFound {
            attr[attrRange].foregroundColor = methodColor
        }
    }
    return attr
}

struct ApiTabView: View {
    @EnvironmentObject private var store: DemoStore
    @Environment(\.connekt) private var c

    var body: some View {
        let safeLang = min(max(0, store.apiLangIndex), DemoStore.apiLangLabels.count - 1)
        let codeBg = c.isDark ? Color(hex: 0x0A0A0C) : Color(hex: 0xF6F6F9)

        return ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                VStack(alignment: .leading, spacing: 10) {
                    Text("SDK API Reference")
                        .font(ConnektFont.title)
                        .foregroundColor(c.text1)
                    Text("Mobile and web apps connect as Clients. Node.js, Python and Rust apps host the Hub.")
                        .font(ConnektFont.bodySm)
                        .foregroundColor(c.text2)
                    SegmentedControl(options: apiShortLabels, selectedIndex: safeLang, mono: true) { idx in
                        store.apiLangIndex = idx
                        store.broadcastNavSync(tab: .api, scene: .home, apiLang: idx)
                    }
                }

                ForEach(apiSections) { section in
                    let entries = section.entries[min(safeLang, section.entries.count - 1)]
                    let code = section.snippets[min(safeLang, section.snippets.count - 1)]

                    AppCard {
                        Text(section.title)
                            .font(ConnektFont.heading)
                            .foregroundColor(c.text1)
                        Spacer().frame(height: 2)
                        Text(section.subtitle)
                            .font(ConnektFont.bodySm)
                            .foregroundColor(c.text2)

                        VStack(alignment: .leading, spacing: 10) {
                            ForEach(entries) { entry in
                                VStack(alignment: .leading, spacing: 4) {
                                    Text(entry.signature)
                                        .font(.custom("JetBrainsMono-Medium", size: 11))
                                        .foregroundColor(c.accentText)
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 4)
                                        .background(c.accentSubtle)
                                        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                                    Text(entry.summary)
                                        .font(ConnektFont.bodySm)
                                        .foregroundColor(c.text2)
                                }
                            }

                            // Framed Syntax-Highlighted Code Block (matching Android PlaygroundTab 1:1)
                            VStack(spacing: 0) {
                                HStack {
                                    Text(DemoStore.apiLangLabels[safeLang].uppercased())
                                        .font(ConnektFont.tag)
                                        .foregroundColor(c.text3)
                                    Spacer()
                                    Button {
                                        UIPasteboard.general.string = code
                                        store.showToast("Copied \(DemoStore.apiLangLabels[safeLang]) snippet")
                                    } label: {
                                        HStack(spacing: 4) {
                                            Image(systemName: "doc.on.doc")
                                                .font(.system(size: 11, weight: .medium))
                                            Text("Copy")
                                                .font(ConnektFont.caption)
                                        }
                                        .foregroundColor(c.text2)
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 4)
                                        .background(c.surface)
                                        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                                        .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).stroke(c.border, lineWidth: 1))
                                    }
                                    .buttonStyle(.plain)
                                }
                                .padding(.horizontal, 12)
                                .padding(.vertical, 7)
                                .background(c.surface2)

                                ConnektDivider()

                                ScrollView(.horizontal, showsIndicators: false) {
                                    Text(highlightApiCode(code, isDark: c.isDark))
                                        .lineSpacing(5)
                                        .fixedSize(horizontal: true, vertical: true)
                                        .padding(14)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(codeBg)
                            }
                            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                            .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).stroke(c.border, lineWidth: 1))
                        }
                        .padding(.top, 12)
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 12)
            .padding(.bottom, 28)
        }
        .background(c.bg)
    }
}

// MARK: - Logs Tab (Packet Inspector, Parity with Android InspectorTab)

struct LogsTabView: View {
    @EnvironmentObject private var store: DemoStore
    @Environment(\.connekt) private var c

    @State private var filterIdx: Int = 0
    private let filters = ["All", "In", "Out", "RPC", "Errors"]

    private var filtered: [InspectorEntry] {
        store.logs.filter { e in
            switch filterIdx {
            case 1: return e.direction == .inData || e.direction == .inReq
            case 2: return e.direction == .outData || e.direction == .outReq
            case 3: return e.direction == .inReq || e.direction == .outReq
            case 4: return e.direction == .error
            default: return true
            }
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 6) {
                SegmentedControl(options: filters, selectedIndex: filterIdx) { filterIdx = $0 }
                IconActionButton(systemImage: "trash", tint: c.text3) {
                    store.clearLogs()
                    store.showToast("Log cleared")
                }
            }
            .padding(.leading, 16)
            .padding(.trailing, 8)
            .padding(.vertical, 10)

            if filtered.isEmpty {
                VStack(spacing: 8) {
                    Spacer()
                    Image(systemName: "text.alignleft")
                        .font(.system(size: 32, weight: .light))
                        .foregroundColor(c.text3)
                    Text("Nothing logged yet")
                        .font(ConnektFont.heading)
                        .foregroundColor(c.text2)
                    Text("Frames, RPCs, and transport changes appear here in real time.")
                        .font(ConnektFont.bodySm)
                        .foregroundColor(c.text3)
                        .multilineTextAlignment(.center)
                    Spacer()
                }
                .padding(.horizontal, 32)
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("\(filtered.count) event\(filtered.count == 1 ? "" : "s")")
                            .font(ConnektFont.caption)
                            .foregroundColor(c.text3)
                            .padding(.leading, 4)

                        AppCard(padding: 0) {
                            let rows = Array(filtered.prefix(120))
                            ForEach(Array(rows.enumerated()), id: \.element.id) { idx, entry in
                                logRow(entry)
                                if idx < rows.count - 1 {
                                    ConnektDivider().padding(.leading, 54)
                                }
                            }
                        }
                    }
                    .padding(.horizontal, 16)
                    .padding(.bottom, 24)
                }
            }
        }
        .background(c.bg)
    }

    private func logRow(_ entry: InspectorEntry) -> some View {
        let icon: String
        let tint: Color
        let kind: String
        switch entry.direction {
        case .inData:
            icon = "arrow.down.left"; tint = c.text2; kind = "DATA"
        case .outData:
            icon = "arrow.up.right"; tint = c.text2; kind = "DATA"
        case .inReq:
            icon = "arrow.down.left"; tint = c.text2; kind = "RPC"
        case .outReq:
            icon = "arrow.up.right"; tint = c.text2; kind = "RPC"
        case .error:
            icon = "exclamationmark.triangle"; tint = c.danger; kind = "ERROR"
        case .system:
            icon = "terminal"; tint = c.text3; kind = "SYSTEM"
        }

        return HStack(alignment: .top, spacing: 12) {
            ZStack {
                Circle()
                    .fill(entry.direction == .error ? c.dangerBg : c.surface2)
                    .frame(width: 28, height: 28)
                Image(systemName: icon)
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundColor(tint)
            }
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 8) {
                    Text(entry.channel)
                        .font(ConnektFont.monoMed)
                        .foregroundColor(c.text1)
                        .lineLimit(1)
                    Tag(text: kind, tone: entry.direction == .error ? .danger : .neutral)
                    Spacer()
                    Text(String(entry.timestamp.prefix(8)))
                        .font(ConnektFont.monoXs)
                        .foregroundColor(c.text3)
                }
                Text(entry.summary)
                    .font(ConnektFont.bodySm)
                    .foregroundColor(c.text2)
                    .lineLimit(2)
                Text(entry.sizeBytes > 0 ? "\(entry.peer) \u{00B7} \(formatBytes(Int64(entry.sizeBytes)))" : entry.peer)
                    .font(ConnektFont.monoXs)
                    .foregroundColor(c.text3)
                    .lineLimit(1)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 11)
    }
}
