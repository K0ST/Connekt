import SwiftUI
import ConnektClient

struct HubTabView: View {
    @EnvironmentObject private var store: DemoStore
    @Environment(\.connekt) private var c

    @State private var actionIndex: Int = 0 // 0 = Request, 1 = Send, 2 = Subscribe
    @State private var reqChannel: String = "echo"
    @State private var sendChannel: String = "chat"
    @State private var subChannelInput: String = "chat"
    @State private var payloadText: String = ""
    @State private var busy: Bool = false
    @State private var showLinkDetails: Bool = false
    @State private var quickLanUrl: String = ""

    private var effectiveTarget: String { store.selectedHubTarget }

    private var targetLabel: String {
        if effectiveTarget == Target.pc { return "PC Hub" }
        if effectiveTarget == Target.all { return "All (\(store.otherPeers.count + 1))" }
        return store.displayName(for: effectiveTarget)
    }

    private var isConnected: Bool {
        if case .connected = store.connectionState { return true }
        return false
    }

    private var activeTransports: (TransportKind?, [TransportKind]) {
        if case .connected(let active, let all) = store.connectionState {
            return (active, all)
        }
        return (nil, [])
    }

    var body: some View {
        ScrollView {
            VStack(spacing: 12) {
                TopologyCardView(
                    selectedTarget: effectiveTarget,
                    onSelectTarget: { next in
                        store.selectedHubTarget = next
                        if next == Target.all && actionIndex == 0 {
                            actionIndex = 1
                        }
                    }
                )

                interactionCard
                linkDetailsCard
            }
            .padding(.horizontal, 16)
            .padding(.top, 10)
            .padding(.bottom, 24)
        }
        .background(c.bg)
        .onAppear {
            if payloadText.isEmpty {
                payloadText = "hello from \(store.myName)"
            }
            if quickLanUrl.isEmpty {
                #if targetEnvironment(simulator)
                quickLanUrl = store.cachedLanUrls.first ?? "ws://127.0.0.1:9527/ws"
                #else
                quickLanUrl = store.cachedLanUrls.first(where: { $0.hasPrefix("wss://") }) ?? ""
                #endif
            }
        }
    }

    // MARK: - Focused Node Interaction Card

    private var targetPlatform: String? {
        if effectiveTarget == Target.pc { return "pc" }
        if effectiveTarget == Target.all { return nil }
        return store.otherPeers.first(where: { $0.peerId == effectiveTarget })?.platform
    }

    private var targetSubtitle: String {
        if effectiveTarget == Target.all { return "Broadcast to every online peer" }
        if effectiveTarget == Target.pc { return "PC Hub \u{00B7} pc" }
        if let p = store.otherPeers.first(where: { $0.peerId == effectiveTarget }) {
            return formatPlatformDevice(platform: p.platform, device: p.model)
        }
        return effectiveTarget
    }

    private var interactionCard: some View {
        let isBroadcast = effectiveTarget == Target.all
        return AppCard {
            HStack(spacing: 8) {
                if let tp = targetPlatform {
                    PlatformIcon(platform: tp, size: 15, color: isConnected ? c.accentText : c.text3)
                } else {
                    StatusDot(color: isConnected ? c.success : c.danger, size: 8, pulse: isConnected)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text("Target: \(targetLabel)")
                        .font(ConnektFont.heading)
                        .foregroundColor(c.text1)
                        .lineLimit(1)
                    Text(targetSubtitle)
                        .font(ConnektFont.monoXs)
                        .foregroundColor(c.text3)
                        .lineLimit(1)
                }
                Spacer()
                if let subCh = store.hubSubChannel {
                    Tag(text: "SUB \(subCh)", tone: .info)
                }
            }

            Spacer().frame(height: 12)
            SegmentedControl(options: ["Request", "Send", "Subscribe"], selectedIndex: actionIndex) { idx in
                actionIndex = idx
            }
            Spacer().frame(height: 14)

            if actionIndex == 0 {
                FieldLabel("Channel")
                Spacer().frame(height: 6)
                HStack(spacing: 6) {
                    ForEach(["echo", "device_info"], id: \.self) { ch in
                        Chip(label: ch, selected: reqChannel == ch, small: true) {
                            reqChannel = ch
                        }
                    }
                    Spacer()
                }
                if reqChannel == "echo" {
                    Spacer().frame(height: 10)
                    FieldLabel("Message")
                    Spacer().frame(height: 6)
                    ConnektTextField(text: $payloadText, placeholder: "Enter message to echo...")
                }
                Spacer().frame(height: 12)
                PrimaryButton(
                    title: busy ? "Waiting reply..." : "Send Request -> \(targetLabel)",
                    systemImage: "arrow.left.arrow.right",
                    enabled: !busy && isConnected && !isBroadcast
                ) {
                    guard store.canSend(to: effectiveTarget) else { return }
                    busy = true
                    Task { [effectiveTarget] in
                        let body = reqChannel == "device_info" ? "" : payloadText
                        let res = await store.hubRequest(target: effectiveTarget, channel: reqChannel, text: body)
                        busy = false
                        if res.isError { store.showToast(res.text) }
                    }
                }
                if isBroadcast {
                    Spacer().frame(height: 6)
                    Text("RPC requires a single target. Tap PC Hub or a device in the topology above.")
                        .font(ConnektFont.caption)
                        .foregroundColor(c.text3)
                }
            } else if actionIndex == 1 {
                FieldLabel("Channel")
                Spacer().frame(height: 6)
                HStack(spacing: 6) {
                    ForEach(["chat", "notify"], id: \.self) { ch in
                        Chip(label: ch, selected: sendChannel == ch, small: true) {
                            sendChannel = ch
                        }
                    }
                    Spacer()
                }
                Spacer().frame(height: 10)
                FieldLabel("Message")
                Spacer().frame(height: 6)
                ConnektTextField(text: $payloadText, placeholder: "Type a message...")
                Spacer().frame(height: 12)
                PrimaryButton(
                    title: "Send -> \(targetLabel)",
                    systemImage: "paperplane.fill",
                    enabled: !busy && isConnected && !payloadText.trimmingCharacters(in: .whitespaces).isEmpty
                ) {
                    guard store.canSend(to: effectiveTarget) else { return }
                    busy = true
                    Task { [effectiveTarget] in
                        let ok = await store.hubSend(target: effectiveTarget, channel: sendChannel, text: payloadText)
                        busy = false
                        if ok { store.showToast("Sent to \(targetLabel)") }
                    }
                }
            } else {
                FieldLabel("Channel to subscribe")
                Spacer().frame(height: 6)
                HStack(spacing: 6) {
                    ForEach(["chat", "notify", "*"], id: \.self) { ch in
                        Chip(label: ch == "*" ? "* (all)" : ch, selected: subChannelInput == ch, small: true) {
                            subChannelInput = ch
                        }
                    }
                    Spacer()
                }
                Spacer().frame(height: 12)
                if store.hubSubChannel == subChannelInput {
                    SecondaryButton(title: "Unsubscribe (\(subChannelInput))", systemImage: "stop.fill", danger: true) {
                        store.toggleHubSubscribe(nil)
                        store.showToast("Unsubscribed")
                    }
                } else {
                    PrimaryButton(title: "Subscribe (\(subChannelInput))", systemImage: "antenna.radiowaves.left.and.right") {
                        store.toggleHubSubscribe(subChannelInput)
                        store.showToast("Listening on \(subChannelInput)")
                    }
                }
            }

            Spacer().frame(height: 14)
            ConnektDivider()
            Spacer().frame(height: 10)

            HStack {
                Overline("Recent activity")
                Spacer()
                if !store.hubFeed.isEmpty {
                    Button("Clear") { store.clearHubFeed() }
                        .font(ConnektFont.caption)
                        .foregroundColor(c.text3)
                        .buttonStyle(.plain)
                }
            }
            Spacer().frame(height: 8)

            if store.hubFeed.isEmpty {
                Text("Replies and subscribed messages appear here in real time.")
                    .font(ConnektFont.bodySm)
                    .foregroundColor(c.text3)
            } else {
                VStack(spacing: 6) {
                    ForEach(store.hubFeed.prefix(6)) { item in
                        HStack(spacing: 8) {
                            let tone: Tone = item.isError ? .danger : (item.kind == "REQ" ? .success : (item.kind == "SUB" ? .info : .neutral))
                            let badge = (item.elapsedMs != nil && !item.isError)
                                ? String(format: "%.1fms", item.elapsedMs ?? 0)
                                : item.kind
                            Tag(text: badge, tone: tone)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(item.text)
                                    .font(ConnektFont.monoSm)
                                    .foregroundColor(item.isError ? c.danger : c.text1)
                                    .lineLimit(2)
                                Text("\(item.channel) \u{00B7} \(item.peer) \u{00B7} \(item.timestamp.prefix(8))")
                                    .font(ConnektFont.monoXs)
                                    .foregroundColor(c.text3)
                                    .lineLimit(1)
                            }
                            Spacer(minLength: 0)
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 8)
                        .background(c.surface2)
                        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                    }
                }
            }
        }
    }

    // MARK: - Link Details Accordion

    private var linkDetailsCard: some View {
        let (active, all) = activeTransports
        let hasUsb = all.contains(.usbmux)
        let hasLan = all.contains(.lan)
        let statusSummary: String = {
            if !isConnected { return "Offline" }
            if hasUsb && hasLan { return "USB + Wi-Fi (Hot Standby)" }
            if active == .usbmux { return "USB (usbmuxd)" }
            return "Wi-Fi (LAN WebSocket)"
        }()

        return AppCard {
            Button {
                withAnimation(.easeInOut(duration: 0.18)) { showLinkDetails.toggle() }
            } label: {
                HStack(spacing: 10) {
                    Image(systemName: hasUsb ? "cable.connector" : "wifi")
                        .font(.system(size: 15, weight: .medium))
                        .foregroundColor(isConnected ? c.accentText : c.text3)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Link details")
                            .font(ConnektFont.heading)
                            .foregroundColor(c.text1)
                        Text(statusSummary)
                            .font(ConnektFont.caption)
                            .foregroundColor(c.text2)
                    }
                    Spacer()
                    Image(systemName: showLinkDetails ? "chevron.up" : "chevron.down")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundColor(c.text3)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if showLinkDetails {
                Spacer().frame(height: 12)
                ConnektDivider()
                Spacer().frame(height: 12)

                HStack(spacing: 8) {
                    StatColumn(label: "Client ID", value: String(store.peerId.prefix(16)))
                    StatColumn(label: "Active", value: active?.wireName.uppercased() ?? "NONE")
                    StatColumn(label: "Links", value: "\(all.count)")
                }

                Spacer().frame(height: 12)
                FieldLabel("Attach / Switch LAN WebSocket")
                Spacer().frame(height: 6)
                HStack(spacing: 8) {
                    ConnektTextField(text: $quickLanUrl, placeholder: "wss://computer:port/ws", mono: true)
                    Button("Connect") {
                        store.connectLan(quickLanUrl)
                    }
                    .font(ConnektFont.label)
                    .foregroundColor(c.onAccent)
                    .padding(.horizontal, 12)
                    .frame(height: 38)
                    .background(c.accent)
                    .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                    .buttonStyle(.plain)
                }
            }
        }
    }
}

// MARK: - Live Interactive Topology Card (1:1 Parity with Android TopologyCard)

private struct TopoNode: Identifiable {
    var id: String { peerId }
    let peerId: String
    let title: String
    let platform: String
    let device: String
    let isSelf: Bool
    let dualLink: Bool
    let transportWire: String
    var enteringAt: TimeInterval? = nil
    var leavingAt: TimeInterval? = nil

    var isUsb: Bool {
        transportWire == "usbmux" || transportWire == "adb"
    }
}

private func topoTransportLabel(_ wire: String) -> String {
    switch wire {
    case "adb", "usbmux": return "USB"
    case "lan": return "Wi-Fi"
    default: return wire.uppercased()
    }
}

private func topoTransportIcon(_ wire: String) -> String {
    switch wire {
    case "adb", "usbmux": return "cable.connector"
    default: return "wifi"
    }
}

struct TopologyCardView: View {
    @EnvironmentObject private var store: DemoStore
    @Environment(\.connekt) private var c

    let selectedTarget: String
    let onSelectTarget: (String) -> Void

    @State private var initializedPeers: Bool = false
    @State private var seenOthers: [String: TopoNode] = [:]
    @State private var enteringAt: [String: TimeInterval] = [:]
    @State private var leavingNodes: [String: (TopoNode, TimeInterval)] = [:]

    private var connectionMeta: (connected: Bool, activeWire: String?, selfDual: Bool) {
        if case .connected(let active, let all) = store.connectionState {
            return (true, active.wireName, all.count > 1)
        }
        return (false, nil, false)
    }

    private func buildLiveOtherNodes() -> [TopoNode] {
        store.otherPeers.map { p in
            let links = p.transports.isEmpty ? [p.activeTransport] : p.transports
            let dev = p.model.trimmingCharacters(in: .whitespacesAndNewlines)
            return TopoNode(
                peerId: p.peerId,
                title: store.displayName(for: p.peerId, fallback: p.appName.isEmpty ? p.peerId : p.appName),
                platform: p.platform,
                device: dev.isEmpty ? p.platform : dev,
                isSelf: false,
                dualLink: links.count > 1,
                transportWire: p.activeTransport.wireName
            )
        }
        .sorted {
            let l = $0.title.lowercased()
            let r = $1.title.lowercased()
            return l == r ? $0.peerId < $1.peerId : l < r
        }
    }

    private func buildPeerNodes(now: TimeInterval) -> (nodes: [TopoNode], extraCount: Int) {
        let meta = connectionMeta
        let selfPeer = store.peers.first(where: { $0.peerId == store.peerId })
        let selfDev = (selfPeer?.model ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let liveOthers = buildLiveOtherNodes()

        var visibleOthers: [TopoNode] = []
        for var n in liveOthers.prefix(3) {
            if let t = enteringAt[n.peerId], now - t < 1.1 {
                n.enteringAt = t
            }
            visibleOthers.append(n)
        }
        for (id, pair) in leavingNodes {
            if now - pair.1 < 0.9 && !visibleOthers.contains(where: { $0.peerId == id }) && visibleOthers.count < 4 {
                var ghost = pair.0
                ghost.leavingAt = pair.1
                visibleOthers.append(ghost)
            }
        }
        let extraCount = max(0, liveOthers.count - min(3, liveOthers.count))

        let selfNode = TopoNode(
            peerId: store.peerId,
            title: store.myName,
            platform: "ios",
            device: selfDev.isEmpty ? UIDevice.current.model : selfDev,
            isSelf: true,
            dualLink: meta.selfDual,
            transportWire: meta.activeWire ?? "usbmux"
        )

        var all = [selfNode] + visibleOthers
        all.sort {
            let l = $0.title.lowercased()
            let r = $1.title.lowercased()
            return l == r ? $0.peerId < $1.peerId : l < r
        }
        return (all, extraCount)
    }

    var body: some View {
        let meta = connectionMeta
        let rowHeight: CGFloat = 52
        let rowGap: CGFloat = 8
        let padV: CGFloat = 12
        let hubWidth: CGFloat = 86
        let curveGap: CGFloat = 34
        let padH: CGFloat = 10

        return TimelineView(.animation(minimumInterval: 1.0 / 60.0)) { timeline in
            let now = timeline.date.timeIntervalSince1970
            let built = buildPeerNodes(now: now)
            let peerList = built.nodes
            let extraCount = built.extraCount
            let peerColH = rowHeight * CGFloat(peerList.count) + rowGap * CGFloat(max(0, peerList.count - 1))
            let stageH = max(156, peerColH + padV * 2)
            let latestPulse = store.trafficPulses.last(where: { now - $0.createdAt >= 0 && now - $0.createdAt < 2.2 })
            let anyDual = meta.selfDual || peerList.contains(where: { $0.dualLink })

            AppCard {
                CardHeader(
                    title: "Live topology",
                    subtitle: "Tap any node (or All *) to interact below"
                ) {
                    HStack(spacing: 6) {
                        if extraCount > 0 { Tag(text: "+\(extraCount)") }
                        Chip(
                            label: "All *",
                            systemImage: "antenna.radiowaves.left.and.right",
                            selected: selectedTarget == Target.all,
                            small: true
                        ) {
                            onSelectTarget(Target.all)
                        }
                    }
                }

                Spacer().frame(height: 12)

                ZStack(alignment: .topLeading) {
                    // Architectural dot grid, horizontal cubic curves, dual-link standby lines, and 2-hop packet pulses
                    Canvas { ctx, sz in
                        let dotStep: CGFloat = 14
                        var gx = dotStep
                        while gx < sz.width {
                            var gy = dotStep
                            while gy < sz.height {
                                ctx.fill(
                                    Path(ellipseIn: CGRect(x: gx - 0.9, y: gy - 0.9, width: 1.8, height: 1.8)),
                                    with: .color(c.border)
                                )
                                gy += dotStep
                            }
                            gx += dotStep
                        }

                        let hubRightX = padH + hubWidth
                        let hubCenterY = sz.height / 2
                        let peerLeftX = padH + hubWidth + curveGap
                        let topOffset = max(padV, (sz.height - peerColH) / 2)
                        let hubPort = CGPoint(x: hubRightX, y: hubCenterY)

                        let targets: [(TopoNode, CGPoint)] = peerList.enumerated().map { idx, node in
                            let cy = topOffset + CGFloat(idx) * (rowHeight + rowGap) + rowHeight / 2
                            return (node, CGPoint(x: peerLeftX, y: cy))
                        }

                        for (node, dstPt) in targets {
                            let ctrlDx = (dstPt.x - hubPort.x) * 0.52
                            let p1 = CGPoint(x: hubPort.x + ctrlDx, y: hubPort.y)
                            let p2 = CGPoint(x: dstPt.x - ctrlDx, y: dstPt.y)

                            let leaveAge: Double? = node.leavingAt.map { min(1.0, max(0.0, (now - $0) / 0.9)) }
                            let enterAge: Double? = node.enteringAt.map { min(1.0, max(0.0, (now - $0) / 1.1)) }

                            let isNodeHot: Bool = leaveAge == nil && store.trafficPulses.contains { p in
                                let age = now - p.createdAt
                                guard age >= 0 && age <= 1.6 else { return false }
                                return node.isSelf ||
                                    p.peer == node.peerId ||
                                    p.peer == Target.all ||
                                    p.peers.contains(Target.all) ||
                                    p.peers.contains(node.peerId)
                            }

                            let edgeColor: Color
                            if let la = leaveAge {
                                edgeColor = c.danger.opacity(1.0 - la)
                            } else if enterAge != nil {
                                edgeColor = c.success
                            } else if !meta.connected {
                                edgeColor = c.border
                            } else if isNodeHot {
                                edgeColor = c.accent
                            } else {
                                edgeColor = c.borderStrong
                            }

                            var path = Path()
                            path.move(to: hubPort)
                            path.addCurve(to: dstPt, control1: p1, control2: p2)

                            let primaryStyle = leaveAge != nil
                                ? StrokeStyle(lineWidth: 1.4, lineCap: .round, dash: [5, 5])
                                : StrokeStyle(lineWidth: (isNodeHot || enterAge != nil) ? 1.9 : 1.4, lineCap: .round)
                            ctx.stroke(path, with: .color(edgeColor), style: primaryStyle)

                            // Standby dashed LAN link below primary curve when dual-linked (USB + LAN)
                            if leaveAge == nil && node.dualLink && meta.connected {
                                let offY: CGFloat = 6
                                var standby = Path()
                                standby.move(to: CGPoint(x: hubPort.x, y: hubPort.y + offY))
                                standby.addCurve(
                                    to: CGPoint(x: dstPt.x, y: dstPt.y + offY),
                                    control1: CGPoint(x: p1.x, y: p1.y + offY),
                                    control2: CGPoint(x: p2.x, y: p2.y + offY)
                                )
                                ctx.stroke(
                                    standby,
                                    with: .color(c.text3.opacity(0.55)),
                                    style: StrokeStyle(lineWidth: 1.1, lineCap: .round, dash: [5, 5])
                                )
                            }

                            // Join / leave ripple ring on peer port
                            if let ea = enterAge {
                                let r = 3.0 + 12.0 * ea
                                ctx.stroke(
                                    Path(ellipseIn: CGRect(x: dstPt.x - r, y: dstPt.y - r, width: r * 2, height: r * 2)),
                                    with: .color(c.success.opacity((1.0 - ea) * 0.85)),
                                    lineWidth: 1.5
                                )
                            } else if let la = leaveAge {
                                let r = 3.0 + 12.0 * la
                                ctx.stroke(
                                    Path(ellipseIn: CGRect(x: dstPt.x - r, y: dstPt.y - r, width: r * 2, height: r * 2)),
                                    with: .color(c.danger.opacity((1.0 - la) * 0.85)),
                                    lineWidth: 1.5
                                )
                            }

                            // Peer left port dot
                            let portCol: Color = {
                                if let la = leaveAge { return c.danger.opacity(1.0 - la) }
                                return meta.connected ? c.success : c.text3
                            }()
                            ctx.fill(
                                Path(ellipseIn: CGRect(x: dstPt.x - 2.8, y: dstPt.y - 2.8, width: 5.6, height: 5.6)),
                                with: .color(portCol)
                            )
                        }

                        // Hub right port dot
                        ctx.fill(
                            Path(ellipseIn: CGRect(x: hubPort.x - 3.2, y: hubPort.y - 3.2, width: 6.4, height: 6.4)),
                            with: .color(meta.connected ? c.success : c.warning)
                        )

                        // Render active 2-hop packet pulses along horizontal cubic curves (matching Android 1:1)
                        let selfPt = targets.first(where: { $0.0.isSelf })?.1
                        let otherTargets = targets.filter { !$0.0.isSelf }
                        let durSec = 0.68
                        let relayDelaySec = 0.26

                        func drawDot(from: CGPoint, to: CGPoint, localAge: Double, color: Color) {
                            guard localAge >= 0 && localAge <= durSec else { return }
                            let raw = min(1.0, max(0.0, localAge / durSec))
                            let t = raw < 0.5 ? 2.0 * raw * raw : 1.0 - pow(-2.0 * raw + 2.0, 2.0) / 2.0
                            let ctrlDx = (to.x - from.x) * 0.52
                            let pt = cubicBezier(
                                p0: from,
                                p1: CGPoint(x: from.x + ctrlDx, y: from.y),
                                p2: CGPoint(x: to.x - ctrlDx, y: to.y),
                                p3: to,
                                t: t
                            )
                            let alpha = raw > 0.85 ? (1.0 - raw) / 0.15 : 1.0
                            ctx.fill(
                                Path(ellipseIn: CGRect(x: pt.x - 6.5, y: pt.y - 6.5, width: 13.0, height: 13.0)),
                                with: .color(color.opacity(alpha * 0.28))
                            )
                            ctx.fill(
                                Path(ellipseIn: CGRect(x: pt.x - 3.2, y: pt.y - 3.2, width: 6.4, height: 6.4)),
                                with: .color(color.opacity(alpha))
                            )
                        }

                        if let selfPt {
                            for p in store.trafficPulses {
                                let age = now - p.createdAt
                                guard age >= 0 && age <= durSec + 0.34 else { continue }
                                let isOut = (p.direction == .outData || p.direction == .outReq)
                                let col: Color = (p.direction == .error) ? c.danger : (isOut ? c.accent : c.success)

                                if isOut {
                                    // Hop 1: self -> PC Hub
                                    drawDot(from: selfPt, to: hubPort, localAge: age, color: col)
                                    // Hop 2: PC Hub -> target peer(s) after 260ms relay
                                    if !p.peers.isEmpty {
                                        if p.peers.contains(Target.all) {
                                            for (_, otherPt) in otherTargets {
                                                drawDot(from: hubPort, to: otherPt, localAge: age - relayDelaySec, color: col)
                                            }
                                        } else {
                                            for (node, otherPt) in otherTargets where p.peers.contains(node.peerId) {
                                                drawDot(from: hubPort, to: otherPt, localAge: age - relayDelaySec, color: col)
                                            }
                                        }
                                    } else if p.peer == Target.all {
                                        for (_, otherPt) in otherTargets {
                                            drawDot(from: hubPort, to: otherPt, localAge: age - relayDelaySec, color: col)
                                        }
                                    } else if p.peer != Target.pc && p.peer != store.peerId {
                                        if let otherPt = otherTargets.first(where: { $0.0.peerId == p.peer })?.1 {
                                            drawDot(from: hubPort, to: otherPt, localAge: age - relayDelaySec, color: col)
                                        }
                                    }
                                } else {
                                    // Inbound traffic
                                    if p.peer != Target.pc && p.peer != store.peerId {
                                        // Hop 1: source peer -> PC Hub, Hop 2: PC Hub -> self
                                        if let otherPt = otherTargets.first(where: { $0.0.peerId == p.peer })?.1 {
                                            drawDot(from: otherPt, to: hubPort, localAge: age, color: col)
                                        }
                                        drawDot(from: hubPort, to: selfPt, localAge: age - relayDelaySec, color: col)
                                    } else {
                                        // Direct from PC Hub -> self
                                        drawDot(from: hubPort, to: selfPt, localAge: age, color: col)
                                    }
                                }
                            }
                        }
                    }

                    // Foreground interactive Hub & Peer node cards
                    HStack(alignment: .center, spacing: curveGap) {
                        // Left: Compact PC Hub anchor card (matching Android 1:1)
                        let hubSelected = selectedTarget == Target.pc
                        let hubDotColor: Color = {
                            switch store.connectionState {
                            case .connected: return c.success
                            case .connecting: return c.warning
                            case .disconnected: return c.danger
                            }
                        }()
                        let isConnecting: Bool = {
                            if case .connecting = store.connectionState { return true }
                            return false
                        }()

                        Button {
                            onSelectTarget(Target.pc)
                        } label: {
                            VStack(spacing: 5) {
                                ZStack {
                                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                                        .fill(c.surface2)
                                        .frame(width: 28, height: 28)
                                    Image(systemName: "desktopcomputer")
                                        .font(.system(size: 14, weight: .medium))
                                        .foregroundColor(meta.connected ? c.text1 : c.text3)
                                }

                                HStack(spacing: 4) {
                                    Text("PC Hub")
                                        .font(.custom("Inter-Medium", size: 11.5))
                                        .foregroundColor(c.text1)
                                        .lineLimit(1)
                                    StatusDot(color: hubDotColor, size: 6, pulse: isConnecting)
                                }

                                Text(meta.connected ? "\(store.peers.count) online" : "Offline")
                                    .font(.custom("JetBrainsMono-Regular", size: 9.5))
                                    .foregroundColor(c.text3)
                                    .lineLimit(1)

                                if let wire = meta.activeWire {
                                    HStack(spacing: 3) {
                                        Image(systemName: topoTransportIcon(wire))
                                            .font(.system(size: 10, weight: .semibold))
                                        Text(topoTransportLabel(wire).uppercased())
                                            .font(ConnektFont.tag)
                                    }
                                    .foregroundColor(c.success)
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(c.successBg)
                                    .clipShape(RoundedRectangle(cornerRadius: 5, style: .continuous))
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 5, style: .continuous)
                                            .stroke(c.success.opacity(0.35), lineWidth: 0.75)
                                    )
                                }
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 10)
                            .frame(width: hubWidth)
                            .background(hubSelected ? c.accentSubtle : c.surface)
                            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                            .overlay(
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .stroke(
                                        hubSelected ? c.accent : (meta.connected ? c.borderStrong : c.border),
                                        lineWidth: hubSelected ? 1.5 : 1.0
                                    )
                            )
                        }
                        .buttonStyle(.plain)

                        // Right: Vertically stacked full-detail peer cards
                        VStack(spacing: rowGap) {
                            ForEach(peerList) { node in
                                let leaveFrac: Double? = node.leavingAt.map { min(1.0, max(0.0, (now - $0) / 0.9)) }
                                let isLeaving = leaveFrac != nil
                                let isEntering = node.enteringAt != nil && !isLeaving
                                let cardAlpha = leaveFrac.map { max(0.05, 1.0 - $0) } ?? 1.0
                                let isSelected = !node.isSelf && selectedTarget == node.peerId
                                let cardBorder: Color = {
                                    if isLeaving { return c.danger }
                                    if isEntering { return c.success }
                                    if isSelected { return c.accent }
                                    if node.isSelf { return c.borderStrong }
                                    return c.border
                                }()
                                let iconTint: Color = {
                                    if isLeaving { return c.danger }
                                    if isEntering { return c.success }
                                    if node.isSelf { return c.accentText }
                                    return c.text2
                                }()

                                let cardView = ZStack(alignment: .topTrailing) {
                                    HStack(spacing: 8) {
                                        PlatformIcon(platform: node.platform, size: 15, color: iconTint)

                                        VStack(alignment: .leading, spacing: 2) {
                                            HStack(spacing: 5) {
                                                Text(node.title)
                                                    .font(.custom("Inter-SemiBold", size: 12.5))
                                                    .foregroundColor(c.text1)
                                                    .lineLimit(1)
                                                if isLeaving {
                                                    Tag(text: "Offline", tone: .danger)
                                                } else if isEntering {
                                                    Tag(text: "Joined", tone: .success)
                                                }
                                            }
                                            .padding(.trailing, node.dualLink ? 44 : 26)

                                            HStack(spacing: 5) {
                                                Text((!meta.connected && node.isSelf) ? "\(node.device) \u{00B7} Offline" : node.device)
                                                    .font(.custom("JetBrainsMono-Regular", size: 10))
                                                    .foregroundColor(c.text3)
                                                    .lineLimit(1)
                                                if node.isSelf && !isLeaving && !isEntering {
                                                    Tag(text: "You", tone: .neutral)
                                                }
                                            }
                                        }

                                        Spacer(minLength: 0)

                                        if !node.isSelf && !isLeaving {
                                            VStack {
                                                Spacer()
                                                Image(systemName: "chevron.right")
                                                    .font(.system(size: 11, weight: .semibold))
                                                    .foregroundColor(c.text3)
                                                    .padding(.bottom, 6)
                                            }
                                        }
                                    }
                                    .padding(.horizontal, 10)
                                    .frame(maxWidth: .infinity, maxHeight: .infinity)

                                    // Prominent green USB / Wi-Fi corner badge pinned top-right (matching Android)
                                    TransportCornerBadgeView(
                                        activeWire: node.transportWire,
                                        dualLink: node.dualLink,
                                        online: meta.connected && !isLeaving
                                    )
                                    .padding(.top, 5)
                                    .padding(.trailing, 6)
                                }
                                .frame(maxWidth: .infinity)
                                .frame(height: rowHeight)
                                .opacity(cardAlpha)
                                .background(isSelected ? c.accentSubtle : c.surface)
                                .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                                .overlay(
                                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                                        .stroke(cardBorder, lineWidth: (isSelected || isEntering || isLeaving) ? 1.5 : 1.0)
                                )

                                if node.isSelf || isLeaving {
                                    cardView
                                } else {
                                    Button {
                                        onSelectTarget(node.peerId)
                                    } label: {
                                        cardView
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                        }
                    }
                    .padding(.horizontal, padH)
                    .padding(.vertical, padV)
                    .frame(maxWidth: .infinity, minHeight: stageH)
                }
                .frame(height: stageH)
                .background(c.bg)
                .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .stroke(c.borderSubtle, lineWidth: 1)
                )

                Spacer().frame(height: 10)

                // Clean single-line legend + live channel badge (matching Android)
                HStack(spacing: 12) {
                    TopoLegendItem(dotColor: c.accent, label: "Outbound")
                    TopoLegendItem(dotColor: c.success, label: "Inbound")
                    if anyDual {
                        TopoLegendItem(dotColor: c.text3, label: "Dashed: LAN")
                    }
                    if let pulse = latestPulse {
                        Spacer(minLength: 4)
                        let trafficText = pulse.sizeBytes > 0
                            ? "\(pulse.channel) \u{00B7} \(formatBytes(Int64(pulse.sizeBytes)))"
                            : pulse.channel
                        Text(trafficText)
                            .font(.custom("JetBrainsMono-Regular", size: 10))
                            .foregroundColor(c.accentText)
                            .lineLimit(1)
                    } else {
                        Spacer(minLength: 0)
                    }
                }
            }
        }
        .onChange(of: store.peers.map(\.peerId)) { _ in
            let t = Date().timeIntervalSince1970
            let nextList = buildLiveOtherNodes()
            let nextMap = Dictionary(uniqueKeysWithValues: nextList.map { ($0.peerId, $0) })
            if initializedPeers {
                for joinedId in nextMap.keys where seenOthers[joinedId] == nil {
                    leavingNodes.removeValue(forKey: joinedId)
                    enteringAt[joinedId] = t
                }
                for (oldId, oldNode) in seenOthers where nextMap[oldId] == nil {
                    enteringAt.removeValue(forKey: oldId)
                    leavingNodes[oldId] = (oldNode, t)
                }
            } else if !store.peers.isEmpty {
                initializedPeers = true
            }
            seenOthers = nextMap
        }
    }

    private func cubicBezier(p0: CGPoint, p1: CGPoint, p2: CGPoint, p3: CGPoint, t: Double) -> CGPoint {
        let u = 1.0 - t
        let tt = t * t
        let uu = u * u
        let uuu = uu * u
        let ttt = tt * t
        let x = uuu * p0.x + 3 * uu * t * p1.x + 3 * u * tt * p2.x + ttt * p3.x
        let y = uuu * p0.y + 3 * uu * t * p1.y + 3 * u * tt * p2.y + ttt * p3.y
        return CGPoint(x: x, y: y)
    }
}

private struct TransportCornerBadgeView: View {
    let activeWire: String
    let dualLink: Bool
    let online: Bool
    @Environment(\.connekt) private var c

    var body: some View {
        let fg = online ? c.success : c.text3
        let bg = online ? c.successBg : c.surface2
        let border = online ? c.success.opacity(0.4) : c.border
        let isUsb = (activeWire == "usbmux" || activeWire == "adb")

        HStack(spacing: 4) {
            if dualLink {
                Image(systemName: "cable.connector")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundColor(isUsb ? fg : fg.opacity(0.6))
                Image(systemName: "wifi")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundColor(activeWire == "lan" ? fg : fg.opacity(0.6))
            } else {
                Image(systemName: topoTransportIcon(activeWire))
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundColor(fg)
            }
        }
        .padding(.horizontal, 5)
        .padding(.vertical, 3)
        .background(bg)
        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .stroke(border, lineWidth: 0.75)
        )
    }
}

private struct TopoLegendItem: View {
    let dotColor: Color
    let label: String
    @Environment(\.connekt) private var c

    var body: some View {
        HStack(spacing: 4) {
            Circle()
                .fill(dotColor)
                .frame(width: 6, height: 6)
            Text(label)
                .font(.custom("Inter-Medium", size: 11))
                .foregroundColor(c.text3)
                .lineLimit(1)
        }
    }
}
