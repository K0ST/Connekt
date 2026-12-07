import SwiftUI
import UIKit
import ConnektClient

private let arenaPalette: [Color] = [
    Color(hex: 0xFF5A1F), // Ember
    Color(hex: 0x38BDF8), // Sky
    Color(hex: 0x4ADE80), // Green
    Color(hex: 0xC084FC), // Purple
    Color(hex: 0xFACC15), // Gold
    Color(hex: 0xFB7185), // Rose
]

private let pongPalette: [Color] = [
    Color(hex: 0xFF5A1F), // Ember
    Color(hex: 0x38BDF8), // Sky
    Color(hex: 0x4ADE80), // Green
    Color(hex: 0xC084FC), // Purple
    Color(hex: 0xFACC15), // Gold
]

private let pongEdgeNames: [String] = ["TOP", "BOT", "LEFT", "RIGHT"]
private let arenaPuckRadius: Double = 0.042
private let arenaOrbRadius: Double = 0.021
private let pongInset: Double = 0.046
private let pongBallRadius: Double = 0.017

private func arenaColor(_ idx: Int) -> Color {
    arenaPalette[((idx % arenaPalette.count) + arenaPalette.count) % arenaPalette.count]
}

private func pongColor(_ idx: Int) -> Color {
    pongPalette[((idx % pongPalette.count) + pongPalette.count) % pongPalette.count]
}

private func gameTransportTag(_ state: ConnectionState) -> (String, Tone) {
    if case .connected(let active, _) = state {
        switch active {
        case .usbmux, .adb: return ("USB", .success)
        case .lan: return ("Wi-Fi", .success)
        default: return (active.wireName.uppercased(), .success)
        }
    }
    return ("OFF", .danger)
}

private func triggerGameHaptic(_ kind: String) {
    switch kind {
    case "blast", "goal":
        UINotificationFeedbackGenerator().notificationOccurred(.warning)
        UIImpactFeedbackGenerator(style: .heavy).impactOccurred(intensity: 1.0)
    case "cannon", "smash", "charge_max":
        UIImpactFeedbackGenerator(style: .heavy).impactOccurred(intensity: 0.95)
    case "bhit", "hit", "charge_mid", "surge":
        UIImpactFeedbackGenerator(style: .medium).impactOccurred(intensity: 0.8)
    case "shot", "charge_low", "charge_hum":
        UIImpactFeedbackGenerator(style: .light).impactOccurred(intensity: 0.65)
    default:
        UIImpactFeedbackGenerator(style: .light).impactOccurred(intensity: 0.5)
    }
}

// MARK: - Native UIKit Zero-Latency Touch Pad (Supports Dual-Thumb Multi-Touch at 120Hz)

private final class DirectTouchUIView: UIView {
    var onTouch: ((CGPoint, CGSize, Bool) -> Void)?
    var onEnd: (() -> Void)?
    private weak var trackedTouch: UITouch?

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .clear
        isMultipleTouchEnabled = false
        isExclusiveTouch = false
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let touch = touches.first else { return }
        trackedTouch = touch
        onTouch?(touch.location(in: self), bounds.size, true)
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let touch = trackedTouch, touches.contains(touch) else { return }
        onTouch?(touch.location(in: self), bounds.size, false)
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        if let t = trackedTouch, touches.contains(t) {
            trackedTouch = nil
            onEnd?()
        }
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        if let t = trackedTouch, touches.contains(t) {
            trackedTouch = nil
            onEnd?()
        }
    }
}

private struct DirectTouchOverlay: UIViewRepresentable {
    let onTouch: (CGPoint, CGSize, Bool) -> Void
    let onEnd: () -> Void

    func makeUIView(context: Context) -> DirectTouchUIView {
        let v = DirectTouchUIView()
        v.onTouch = onTouch
        v.onEnd = onEnd
        return v
    }

    func updateUIView(_ uiView: DirectTouchUIView, context: Context) {
        uiView.onTouch = onTouch
        uiView.onEnd = onEnd
    }
}

// MARK: - Shared 60fps FX Structs

private struct FxParticle {
    var x: Double
    var y: Double
    var vx: Double
    var vy: Double
    var life: Double
    let color: Color
    let size: Double
}

private struct FxRing {
    let x: Double
    let y: Double
    var r: Double
    let maxR: Double
    var life: Double
    let color: Color
}

private struct FxPopup {
    let x: Double
    var y: Double
    let text: String
    let color: Color
    var life: Double
}

private final class SmoothedShip {
    var x: Double
    var y: Double
    var angle: Double
    var trail: [(Double, Double)] = []

    init(x: Double, y: Double, angle: Double) {
        self.x = x
        self.y = y
        self.angle = angle
    }
}

private final class SmoothedBullet {
    var x: Double
    var y: Double
    var vx: Double
    var vy: Double
    let power: Double
    let colorIdx: Int
    var lastServerSeq: Int64
    var trail: [(Double, Double)] = []

    init(x: Double, y: Double, vx: Double, vy: Double, power: Double, colorIdx: Int, seq: Int64) {
        self.x = x
        self.y = y
        self.vx = vx
        self.vy = vy
        self.power = power
        self.colorIdx = colorIdx
        self.lastServerSeq = seq
        self.trail.append((x, y))
    }
}

private final class ArenaRenderEngine {
    var ships: [String: SmoothedShip] = [:]
    var bullets: [Int: SmoothedBullet] = [:]
    var particles: [FxParticle] = []
    var rings: [FxRing] = []
    var popups: [FxPopup] = []
    var shake: Double = 0
    var lastSeqHandled: Int64 = 0
    var lastStepTime: TimeInterval = 0

    func consumeEvents(from snap: ArenaSnapshot, myPeerId: String) {
        guard snap.seq > lastSeqHandled else { return }
        lastSeqHandled = snap.seq
        for ev in snap.events {
            let col: Color
            if (ev.kind == "orb" && ev.value >= 3) || ev.kind == "blast" || ev.kind == "cannon" {
                col = Color(hex: 0xFACC15)
            } else {
                col = arenaColor(ev.colorIdx)
            }
            let count: Int
            switch ev.kind {
            case "blast": count = 26
            case "cannon": count = 16
            case "bhit": count = 14
            case "shot": count = 6
            default: count = 12
            }
            let spMult: Double = ev.kind == "blast" ? 1.38 : (ev.kind == "shot" ? 0.55 : 1.0)
            for _ in 0..<count {
                let a = Double.random(in: 0..<(2.0 * .pi))
                let sp = (0.14 + Double.random(in: 0...0.44)) * spMult
                let pCol = (ev.kind == "blast" && Double.random(in: 0...1) < 0.45) ? Color(hex: 0xFF5A1F) : col
                particles.append(
                    FxParticle(
                        x: ev.x,
                        y: ev.y,
                        vx: cos(a) * sp,
                        vy: sin(a) * sp,
                        life: 1.0,
                        color: pCol,
                        size: (ev.kind == "blast" ? 3.2 : 2.2) + Double.random(in: 0...2.8)
                    )
                )
            }
            if ev.kind != "shot" {
                let maxR: Double
                switch ev.kind {
                case "blast": maxR = 0.27
                case "cannon": maxR = 0.16
                case "bhit": maxR = 0.13
                default: maxR = 0.14
                }
                rings.append(FxRing(x: ev.x, y: ev.y, r: arenaPuckRadius * 0.6, maxR: maxR, life: 1.0, color: col))
            }
            if ev.kind == "blast" {
                shake = min(1.2, shake + 0.95)
            } else if ev.kind == "bhit" || ev.kind == "cannon" || ev.kind == "hit" {
                shake = min(1.0, shake + 0.35)
            }
            switch ev.kind {
            case "orb": popups.append(FxPopup(x: ev.x, y: ev.y - 0.03, text: "+\(ev.value)", color: col, life: 1.0))
            case "bhit": popups.append(FxPopup(x: ev.x, y: ev.y - 0.04, text: "HIT +\(ev.value)", color: col, life: 1.05))
            case "blast": popups.append(FxPopup(x: ev.x, y: ev.y - 0.05, text: "BLAST +\(ev.value)!", color: Color(hex: 0xFACC15), life: 1.3))
            default: break
            }
            if ev.targetPeerId == myPeerId && ev.kind != "shot" && ev.kind != "cannon" {
                triggerGameHaptic(ev.kind)
            }
        }
    }

    func step(now: TimeInterval, snap: ArenaSnapshot) {
        let dt: Double
        if lastStepTime == 0 {
            dt = 0.016
        } else {
            dt = min(0.05, max(0.001, now - lastStepTime))
        }
        lastStepTime = now

        var liveIds = Set<String>()
        let shipAlpha = min(1.0, max(0.2, 1.0 - exp(-26.0 * dt)))
        for p in snap.players {
            liveIds.insert(p.peerId)
            let sm = ships[p.peerId] ?? {
                let s = SmoothedShip(x: p.x, y: p.y, angle: p.angle)
                ships[p.peerId] = s
                return s
            }()
            sm.x += (p.x - sm.x) * shipAlpha
            sm.y += (p.y - sm.y) * shipAlpha
            var diff = p.angle - sm.angle
            while diff > .pi { diff -= 2.0 * .pi }
            while diff < -.pi { diff += 2.0 * .pi }
            sm.angle += diff * shipAlpha
            sm.trail.append((sm.x, sm.y))
            if sm.trail.count > 12 { sm.trail.removeFirst() }
        }
        ships = ships.filter { liveIds.contains($0.key) }

        var liveBullets = Set<Int>()
        for b in snap.bullets {
            liveBullets.insert(b.id)
            if let existing = bullets[b.id] {
                if existing.lastServerSeq != snap.seq {
                    existing.lastServerSeq = snap.seq
                    existing.vx = b.vx
                    existing.vy = b.vy
                    let err = hypot(b.x - existing.x, b.y - existing.y)
                    if err > 0.12 {
                        existing.x = b.x
                        existing.y = b.y
                    } else {
                        existing.x += (b.x - existing.x) * 0.42
                        existing.y += (b.y - existing.y) * 0.42
                    }
                }
                existing.x = min(0.99, max(0.01, existing.x + existing.vx * dt))
                existing.y = min(0.99, max(0.01, existing.y + existing.vy * dt))
                existing.trail.append((existing.x, existing.y))
                let maxLen = existing.power > 0 ? 14 : 7
                while existing.trail.count > maxLen { existing.trail.removeFirst() }
            } else {
                bullets[b.id] = SmoothedBullet(x: b.x, y: b.y, vx: b.vx, vy: b.vy, power: b.power, colorIdx: b.colorIdx, seq: snap.seq)
            }
        }
        bullets = bullets.filter { liveBullets.contains($0.key) }

        shake = max(0, shake - dt * 3.8)
        let damp = exp(-2.5 * dt)
        for i in stride(from: particles.count - 1, through: 0, by: -1) {
            particles[i].x += particles[i].vx * dt
            particles[i].y += particles[i].vy * dt
            particles[i].vx *= damp
            particles[i].vy *= damp
            particles[i].life -= dt * 2.1
            if particles[i].life <= 0 { particles.remove(at: i) }
        }
        for i in stride(from: rings.count - 1, through: 0, by: -1) {
            rings[i].life -= dt * 2.5
            rings[i].r = arenaPuckRadius * 0.6 + (rings[i].maxR - arenaPuckRadius * 0.6) * (1.0 - rings[i].life)
            if rings[i].life <= 0 { rings.remove(at: i) }
        }
        for i in stride(from: popups.count - 1, through: 0, by: -1) {
            popups[i].y -= dt * 0.08
            popups[i].life -= dt * 1.35
            if popups[i].life <= 0 { popups.remove(at: i) }
        }
    }
}

// MARK: - Ember Arena View (1:1 Parity with Android EmberArenaScreen)

struct EmberArenaView: View {
    @EnvironmentObject private var store: DemoStore
    @Environment(\.connekt) private var c
    let onBack: () -> Void

    @State private var engine = ArenaRenderEngine()
    @State private var joyVx: Double = 0
    @State private var joyVy: Double = 0
    @State private var joyActive: Bool = false
    @State private var lastVelSendMs: Double = 0

    @State private var firePressed: Bool = false
    @State private var localCharge: Double = 0
    @State private var fireDownMs: Double = 0
    @State private var chargeTask: Task<Void, Never>? = nil

    private var myPlayer: ArenaPlayer? {
        store.arenaState.players.first(where: { $0.peerId == store.peerId })
    }

    private var myColor: Color {
        myPlayer.map { arenaColor($0.colorIdx) } ?? c.accent
    }

    var body: some View {
        let snap = store.arenaState
        let (wireText, wireTone) = gameTransportTag(store.connectionState)
        let ranked = snap.players.sorted { $0.score == $1.score ? $0.name < $1.name : $0.score > $1.score }
        let matchActive = snap.mode == "play" || snap.mode == "countdown"

        return VStack(spacing: 10) {
            // Row 1: Unified Apps header matching Android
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

                Text("/  Ember Arena")
                    .font(ConnektFont.heading)
                    .foregroundColor(c.text1)
                    .lineLimit(1)

                Spacer(minLength: 4)

                if snap.rttMs > 0.1 {
                    Tag(text: String(format: "%.0fms", snap.rttMs), tone: .success)
                }
                Tag(text: wireText, tone: wireTone)
            }

            // Row 2: Compact live scoreboard + 45s Match button
            HStack(spacing: 8) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        if ranked.isEmpty {
                            Tag(text: "Waiting for PC Hub arena...", tone: .warning)
                        } else {
                            ForEach(ranked) { pl in
                                let col = arenaColor(pl.colorIdx)
                                let isMe = pl.peerId == store.peerId
                                HStack(spacing: 5) {
                                    Circle()
                                        .fill(col)
                                        .frame(width: 7, height: 7)
                                    Text(pl.name)
                                        .font(ConnektFont.caption)
                                        .foregroundColor(c.text1)
                                    if pl.combo >= 2 {
                                        Text("x\(pl.combo)")
                                            .font(ConnektFont.monoXs)
                                            .foregroundColor(c.accentText)
                                    }
                                    Text("\(pl.score)")
                                        .font(ConnektFont.monoMed)
                                        .fontWeight(.semibold)
                                        .foregroundColor(c.text1)
                                }
                                .padding(.horizontal, 9)
                                .padding(.vertical, 5)
                                .background(c.surface)
                                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                                .overlay(
                                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                                        .stroke(isMe ? col.opacity(0.75) : c.border, lineWidth: isMe ? 1.2 : 1.0)
                                )
                            }
                        }
                    }
                }
                .frame(maxWidth: .infinity)

                Button {
                    store.sendArenaCtl(matchActive ? "free" : "start")
                } label: {
                    Text(matchActive ? String(format: "%.0fs End", snap.timeLeft) : "45s Match")
                        .font(ConnektFont.label)
                        .foregroundColor(c.text1)
                        .padding(.horizontal, 12)
                        .frame(height: 32)
                        .background(c.surface2)
                        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).stroke(c.border, lineWidth: 1))
                }
                .buttonStyle(.plain)
            }

            // 1:1 Neon Obsidian Arena Canvas
            GeometryReader { outer in
                let canvasSide = min(outer.size.width, outer.size.height)
                ZStack {
                    TimelineView(.animation(minimumInterval: 1.0 / 60.0)) { timeline in
                        let now = timeline.date.timeIntervalSince1970
                        Canvas { ctx, sz in
                            engine.consumeEvents(from: snap, myPeerId: store.peerId)
                            engine.step(now: now, snap: snap)

                            let side = min(sz.width, sz.height)
                            let sx = engine.shake > 0 ? (Double.random(in: -0.5...0.5)) * engine.shake * 11.0 : 0.0
                            let sy = engine.shake > 0 ? (Double.random(in: -0.5...0.5)) * engine.shake * 11.0 : 0.0
                            let tSec = now.truncatingRemainder(dividingBy: 60.0)

                            // Ambient Ember radial glow
                            let center = CGPoint(x: side / 2 + sx, y: side / 2 + sy)
                            ctx.fill(
                                Path(CGRect(origin: .zero, size: sz)),
                                with: .radialGradient(
                                    Gradient(colors: [Color(hex: 0xFF5A1F, alpha: 0.09), .clear]),
                                    center: center,
                                    startRadius: 0,
                                    endRadius: side * 0.65
                                )
                            )

                            // 3 Radar rings
                            for i in 1...3 {
                                let r = side * 0.14 * Double(i)
                                ctx.stroke(
                                    Path(ellipseIn: CGRect(x: center.x - r, y: center.y - r, width: r * 2, height: r * 2)),
                                    with: .color(Color.white.opacity(0.05)),
                                    lineWidth: 1
                                )
                            }

                            // 10x10 dot grid
                            let step = side / 10.0
                            var gx = step
                            while gx < side {
                                var gy = step
                                while gy < side {
                                    ctx.fill(
                                        Path(ellipseIn: CGRect(x: gx + sx - 1, y: gy + sy - 1, width: 2, height: 2)),
                                        with: .color(Color(hex: 0x9A9AA5, alpha: 0.16))
                                    )
                                    gy += step
                                }
                                gx += step
                            }

                            // Shockwave rings
                            for rg in engine.rings {
                                let r = rg.r * side
                                let cx = rg.x * side + sx
                                let cy = rg.y * side + sy
                                ctx.stroke(
                                    Path(ellipseIn: CGRect(x: cx - r, y: cy - r, width: r * 2, height: r * 2)),
                                    with: .color(rg.color.opacity(min(1, max(0, rg.life * 0.78)))),
                                    lineWidth: max(0.5, 2.4 * rg.life)
                                )
                            }

                            // Energy Orbs (Ember circles + rotating Gold diamonds)
                            for orb in snap.orbs {
                                let px = orb.x * side + sx
                                let py = orb.y * side + sy
                                let pulse = 1.0 + sin(tSec * 8.0 + Double(orb.id)) * 0.14
                                let r = arenaOrbRadius * side * pulse
                                let isGold = orb.value >= 3
                                let col = isGold ? Color(hex: 0xFACC15) : Color(hex: 0xFF5A1F)

                                let glowR = r * 2.5
                                ctx.fill(
                                    Path(ellipseIn: CGRect(x: px - glowR, y: py - glowR, width: glowR * 2, height: glowR * 2)),
                                    with: .radialGradient(
                                        Gradient(colors: [col.opacity(0.52), .clear]),
                                        center: CGPoint(x: px, y: py),
                                        startRadius: 0,
                                        endRadius: glowR
                                    )
                                )
                                if isGold {
                                    let ang = tSec * 3.0
                                    let rawPts: [(Double, Double)] = [(0, -r * 1.15), (r * 0.9, 0), (0, r * 1.15), (-r * 0.9, 0)]
                                    var path = Path()
                                    for (idx, pt) in rawPts.enumerated() {
                                        let rx = px + pt.0 * cos(ang) - pt.1 * sin(ang)
                                        let ry = py + pt.0 * sin(ang) + pt.1 * cos(ang)
                                        if idx == 0 { path.move(to: CGPoint(x: rx, y: ry)) }
                                        else { path.addLine(to: CGPoint(x: rx, y: ry)) }
                                    }
                                    path.closeSubpath()
                                    ctx.fill(path, with: .color(col))
                                    ctx.stroke(path, with: .color(Color(hex: 0xFFFBEB)), lineWidth: 1.2)
                                } else {
                                    let r1 = r * 0.78
                                    let r2 = r * 0.34
                                    ctx.fill(Path(ellipseIn: CGRect(x: px - r1, y: py - r1, width: r1 * 2, height: r1 * 2)), with: .color(col))
                                    ctx.fill(Path(ellipseIn: CGRect(x: px - r2, y: py - r2, width: r2 * 2, height: r2 * 2)), with: .color(Color(hex: 0xFFF3EB)))
                                }
                            }

                            // Projectiles: Pulse Bullets & Charged Plasma Cannonballs
                            for b in engine.bullets.values {
                                let isCannon = b.power > 0
                                let col = isCannon ? Color(hex: 0xFACC15) : arenaColor(b.colorIdx)
                                let br = (isCannon ? (0.022 + 0.014 * b.power) : 0.011) * side
                                let bx = b.x * side + sx
                                let by = b.y * side + sy

                                if b.trail.count > 1 {
                                    for idx in 1..<b.trail.count {
                                        let frac = Double(idx) / Double(b.trail.count)
                                        let p0 = b.trail[idx - 1]
                                        let p1 = b.trail[idx]
                                        let tCol = isCannon ? (frac > 0.6 ? Color(hex: 0xFACC15) : Color(hex: 0xFF5A1F)) : col
                                        var seg = Path()
                                        seg.move(to: CGPoint(x: p0.0 * side + sx, y: p0.1 * side + sy))
                                        seg.addLine(to: CGPoint(x: p1.0 * side + sx, y: p1.1 * side + sy))
                                        ctx.stroke(
                                            seg,
                                            with: .color(tCol.opacity(frac * 0.8)),
                                            style: StrokeStyle(lineWidth: max(2, br * 1.65 * frac), lineCap: .round)
                                        )
                                    }
                                }

                                let haloR = br * (isCannon ? 3.0 : 2.2)
                                ctx.fill(
                                    Path(ellipseIn: CGRect(x: bx - haloR, y: by - haloR, width: haloR * 2, height: haloR * 2)),
                                    with: .radialGradient(
                                        Gradient(colors: [col.opacity(isCannon ? 0.85 : 0.65), .clear]),
                                        center: CGPoint(x: bx, y: by),
                                        startRadius: 0,
                                        endRadius: haloR
                                    )
                                )
                                ctx.fill(Path(ellipseIn: CGRect(x: bx - br, y: by - br, width: br * 2, height: br * 2)), with: .color(col))
                                let coreR = br * (isCannon ? 0.56 : 0.45)
                                ctx.fill(Path(ellipseIn: CGRect(x: bx - coreR, y: by - coreR, width: coreR * 2, height: coreR * 2)), with: .color(.white))
                            }

                            // Players: Directional cyber-ships with cannon barrel, forward chevron & muzzle charge core
                            for pl in snap.players {
                                let sm = engine.ships[pl.peerId]
                                let cx = (sm?.x ?? pl.x) * side + sx
                                let cy = (sm?.y ?? pl.y) * side + sy
                                let angle = sm?.angle ?? pl.angle
                                let pr = arenaPuckRadius * side
                                let col = arenaColor(pl.colorIdx)
                                let effCharge = (pl.peerId == store.peerId) ? max(pl.charge, localCharge) : pl.charge
                                let isCharging = effCharge > 0.04
                                let isHit = pl.hitFlash > 0.2

                                // Motion ribbon trail
                                if let tr = sm?.trail, tr.count > 2 {
                                    for idx in 1..<tr.count {
                                        let frac = Double(idx) / Double(tr.count)
                                        let p0 = tr[idx - 1]
                                        let p1 = tr[idx]
                                        var seg = Path()
                                        seg.move(to: CGPoint(x: p0.0 * side + sx, y: p0.1 * side + sy))
                                        seg.addLine(to: CGPoint(x: p1.0 * side + sx, y: p1.1 * side + sy))
                                        ctx.stroke(
                                            seg,
                                            with: .color(col.opacity(frac * 0.42)),
                                            style: StrokeStyle(lineWidth: max(2, pr * 0.95 * frac), lineCap: .round)
                                        )
                                    }
                                }

                                // Outer neon halo
                                let haloCol: Color = isHit ? .white : (isCharging ? Color(hex: 0xFACC15) : col)
                                let haloR = pr * 2.1
                                ctx.fill(
                                    Path(ellipseIn: CGRect(x: cx - haloR, y: cy - haloR, width: haloR * 2, height: haloR * 2)),
                                    with: .radialGradient(
                                        Gradient(colors: [haloCol.opacity(isCharging ? 0.58 : 0.42), .clear]),
                                        center: CGPoint(x: cx, y: cy),
                                        startRadius: 0,
                                        endRadius: haloR
                                    )
                                )

                                // Rotated ship body
                                ctx.drawLayer { layer in
                                    layer.translateBy(x: cx, y: cy)
                                    layer.rotate(by: Angle(radians: angle))

                                    // Forward cannon barrel
                                    let barrelH = pr * 0.42
                                    let barrelRect = CGRect(x: pr * 0.48, y: -barrelH / 2, width: pr * 0.96, height: barrelH)
                                    layer.fill(Path(roundedRect: barrelRect, cornerRadius: barrelH / 2), with: .color(isHit ? .white : col))
                                    let tipRect = CGRect(x: pr * 1.18, y: -barrelH * 0.30, width: pr * 0.26, height: barrelH * 0.60)
                                    layer.fill(Path(roundedRect: tipRect, cornerRadius: barrelH / 3), with: .color(Color(hex: 0xF8FAFC)))

                                    // Main dark hull + colored ring
                                    let hull = Path(ellipseIn: CGRect(x: -pr, y: -pr, width: pr * 2, height: pr * 2))
                                    layer.fill(hull, with: .color(isHit ? Color(hex: 0x3A1D1D) : Color(hex: 0x141418)))
                                    layer.stroke(hull, with: .color(isHit ? .white : col), lineWidth: isHit ? 3.2 : 2.4)

                                    // Forward directional chevron
                                    var chev = Path()
                                    chev.move(to: CGPoint(x: pr * 0.66, y: 0))
                                    chev.addLine(to: CGPoint(x: -pr * 0.36, y: -pr * 0.46))
                                    chev.addLine(to: CGPoint(x: -pr * 0.12, y: 0))
                                    chev.addLine(to: CGPoint(x: -pr * 0.36, y: pr * 0.46))
                                    chev.closeSubpath()
                                    layer.fill(chev, with: .color(isHit ? .white : col))
                                    layer.stroke(chev, with: .color(Color.white.opacity(0.55)), style: StrokeStyle(lineWidth: 1, lineJoin: .round))

                                    // Muzzle charge plasma orb
                                    if isCharging {
                                        let orbR = pr * (0.28 + 0.56 * effCharge) * (1.0 + sin(tSec * 28.0) * 0.08)
                                        let mx = pr * 1.50
                                        let gR = orbR * 2.4
                                        layer.fill(
                                            Path(ellipseIn: CGRect(x: mx - gR, y: -gR, width: gR * 2, height: gR * 2)),
                                            with: .radialGradient(
                                                Gradient(colors: [Color(hex: 0xFACC15, alpha: 0.85), Color(hex: 0xFF5A1F, alpha: 0.27), .clear]),
                                                center: CGPoint(x: mx, y: 0),
                                                startRadius: 0,
                                                endRadius: gR
                                            )
                                        )
                                        layer.fill(Path(ellipseIn: CGRect(x: mx - orbR, y: -orbR, width: orbR * 2, height: orbR * 2)), with: .color(Color(hex: 0xFACC15)))
                                        let cR = orbR * 0.55
                                        layer.fill(Path(ellipseIn: CGRect(x: mx - cR, y: -cR, width: cR * 2, height: cR * 2)), with: .color(.white))
                                    }
                                }

                                // Outer charge progress arc
                                if isCharging {
                                    let arcR = pr + 5
                                    var arc = Path()
                                    arc.addArc(
                                        center: CGPoint(x: cx, y: cy),
                                        radius: arcR,
                                        startAngle: .degrees(-90),
                                        endAngle: .degrees(-90 + 360 * min(1, max(0, effCharge))),
                                        clockwise: false
                                    )
                                    ctx.stroke(
                                        arc,
                                        with: .color(effCharge >= 0.95 ? .white : Color(hex: 0xFACC15)),
                                        style: StrokeStyle(lineWidth: 2.4, lineCap: .round)
                                    )
                                }

                                // Player nameplate (flips below ship if near top wall)
                                let nameY = (cy - pr - 10 < 14) ? (cy + pr + 12) : (cy - pr - 10)
                                let resolvedName = ctx.resolve(
                                    Text(pl.name)
                                        .font(.system(size: 11, weight: .bold))
                                        .foregroundColor(Color(hex: 0xF4F4F6))
                                )
                                ctx.draw(resolvedName, at: CGPoint(x: cx, y: nameY), anchor: .center)
                            }

                            // Sparks
                            for pt in engine.particles {
                                let r = max(0.5, pt.size * pt.life)
                                let px = pt.x * side + sx
                                let py = pt.y * side + sy
                                ctx.fill(
                                    Path(ellipseIn: CGRect(x: px - r, y: py - r, width: r * 2, height: r * 2)),
                                    with: .color(pt.color.opacity(min(1, max(0, pt.life))))
                                )
                            }

                            // Floating popups
                            for pp in engine.popups {
                                let resolved = ctx.resolve(
                                    Text(pp.text)
                                        .font(.system(size: 12, weight: .bold, design: .monospaced))
                                        .foregroundColor(pp.color.opacity(min(1, max(0, pp.life))))
                                )
                                ctx.draw(resolved, at: CGPoint(x: pp.x * side + sx, y: pp.y * side + sy), anchor: .center)
                            }
                        }
                    }

                    // Center countdown or winner banner
                    if snap.mode == "countdown" || snap.mode == "over" {
                        VStack(spacing: 4) {
                            Text(snap.mode == "countdown" ? "\(max(1, snap.countdown))" : (snap.winner.isEmpty ? "FINISH" : snap.winner))
                                .font(ConnektFont.display)
                                .foregroundColor(Color(hex: 0xF4F4F6))
                            Text(snap.mode == "countdown" ? "GET READY" : "MATCH WINNER")
                                .font(ConnektFont.monoXs)
                                .foregroundColor(Color(hex: 0xFF7A45))
                        }
                        .padding(.horizontal, 24)
                        .padding(.vertical, 14)
                        .background(Color(hex: 0x0A0A0E, alpha: 0.87))
                        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(c.accent.opacity(0.65), lineWidth: 1))
                    }
                }
                .frame(width: canvasSide, height: canvasSide)
                .background(Color(hex: 0x09090D))
                .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(c.borderStrong, lineWidth: 1.2))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }

            // Bottom Dual-Thumb Control Deck (height: 172, 1.42 : 1 ratio)
            GeometryReader { deckGeo in
                let gap: CGFloat = 12
                let usableW = max(100, deckGeo.size.width - gap)
                let leftW = usableW * (1.42 / 2.42)
                let rightW = usableW - leftW

                HStack(spacing: gap) {
                    // LEFT: Larger Circular Analog Joystick Card
                    ZStack(alignment: .topLeading) {
                        Canvas { ctx, sz in
                            let cx = sz.width / 2
                            let cy = sz.height / 2
                            let minD = min(sz.width, sz.height)
                            let baseR = minD * 0.42
                            let travelR = minD * 0.31
                            let knobR = minD * 0.155
                            let ringStroke = c.isDark ? Color(hex: 0x2E2E36) : Color(hex: 0xD2D2DA)
                            let baseFill = c.isDark ? Color(hex: 0x101014) : Color(hex: 0xF2F2F6)

                            let well = Path(ellipseIn: CGRect(x: cx - baseR, y: cy - baseR, width: baseR * 2, height: baseR * 2))
                            ctx.fill(well, with: .color(baseFill))
                            ctx.stroke(well, with: .color(joyActive ? myColor.opacity(0.65) : ringStroke), lineWidth: joyActive ? 2.0 : 1.4)

                            let guideR = baseR * 0.52
                            ctx.stroke(
                                Path(ellipseIn: CGRect(x: cx - guideR, y: cy - guideR, width: guideR * 2, height: guideR * 2)),
                                with: .color(ringStroke.opacity(0.55)),
                                lineWidth: 1
                            )

                            let dotOff = baseR * 0.80
                            let dotCol = c.isDark ? Color(hex: 0x9A9AA5, alpha: 0.33) : Color(hex: 0x6E6E79, alpha: 0.40)
                            for k in 0..<4 {
                                let a = Double(k) * (.pi / 2.0)
                                let dx = cx + cos(a) * dotOff
                                let dy = cy + sin(a) * dotOff
                                ctx.fill(Path(ellipseIn: CGRect(x: dx - 2.2, y: dy - 2.2, width: 4.4, height: 4.4)), with: .color(dotCol))
                            }

                            let mag = hypot(joyVx, joyVy)
                            if joyActive && mag > 0.12 {
                                let deg = atan2(joyVy, joyVx) * 180.0 / .pi
                                var arc = Path()
                                arc.addArc(center: CGPoint(x: cx, y: cy), radius: baseR, startAngle: .degrees(deg - 28), endAngle: .degrees(deg + 28), clockwise: false)
                                ctx.stroke(arc, with: .color(myColor), style: StrokeStyle(lineWidth: 3.2, lineCap: .round))
                            }

                            let kx = cx + joyVx * travelR
                            let ky = cy + joyVy * travelR
                            let glowR = knobR * 1.9
                            ctx.fill(
                                Path(ellipseIn: CGRect(x: kx - glowR, y: ky - glowR, width: glowR * 2, height: glowR * 2)),
                                with: .radialGradient(
                                    Gradient(colors: [myColor.opacity(joyActive ? 0.45 : 0.18), .clear]),
                                    center: CGPoint(x: kx, y: ky),
                                    startRadius: 0,
                                    endRadius: glowR
                                )
                            )
                            let knob = Path(ellipseIn: CGRect(x: kx - knobR, y: ky - knobR, width: knobR * 2, height: knobR * 2))
                            ctx.fill(knob, with: .color(joyActive ? myColor : (c.isDark ? Color(hex: 0x26262E) : Color(hex: 0xE4E4EC))))
                            ctx.stroke(knob, with: .color(joyActive ? Color.white.opacity(0.6) : myColor.opacity(0.7)), lineWidth: 2)
                            let dotR = knobR * 0.34
                            ctx.fill(Path(ellipseIn: CGRect(x: kx - dotR, y: ky - dotR, width: dotR * 2, height: dotR * 2)), with: .color(joyActive ? .white : myColor))
                        }

                        Text("MOVE")
                            .font(ConnektFont.monoXs)
                            .foregroundColor(c.text3)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 7)

                        DirectTouchOverlay(
                            onTouch: { loc, sz, first in
                                let cx = sz.width / 2
                                let cy = sz.height / 2
                                let maxR = max(1, min(sz.width, sz.height) * 0.36)
                                let dx = loc.x - cx
                                let dy = loc.y - cy
                                let dist = hypot(dx, dy)
                                let clamped = min(dist, maxR)
                                let norm = dist > 0.001 ? clamped / maxR : 0
                                let vx = norm < 0.08 ? 0 : (dx / max(0.001, dist)) * norm
                                let vy = norm < 0.08 ? 0 : (dy / max(0.001, dist)) * norm
                                joyActive = true
                                joyVx = vx
                                joyVy = vy
                                let nowMs = ProcessInfo.processInfo.systemUptime * 1000
                                if first || nowMs - lastVelSendMs >= 20 {
                                    lastVelSendMs = nowMs
                                    store.sendArenaVel(vx: vx, vy: vy)
                                }
                            },
                            onEnd: {
                                joyActive = false
                                joyVx = 0
                                joyVy = 0
                                store.sendArenaVel(vx: 0, vy: 0)
                            }
                        )
                    }
                    .frame(width: leftW, height: deckGeo.size.height)
                    .background(c.surface)
                    .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 16, style: .continuous)
                            .stroke(joyActive ? myColor.opacity(0.55) : c.border, lineWidth: 1)
                    )

                    // RIGHT: Circular Tap Bullet / Hold Charge Cannon Button Card
                    let isChargingNow = localCharge > 0.04
                    let btnTextColor = localCharge >= 0.95 ? Color(hex: 0x1A0B04) : c.onAccent
                    ZStack {
                        Canvas { ctx, sz in
                            let cx = sz.width / 2
                            let cy = sz.height / 2
                            let outerR = min(sz.width, sz.height) * 0.40
                            let coreR = outerR * (firePressed ? 0.78 : 0.83)
                            let trackCol = c.isDark ? Color(hex: 0x2B2B33) : Color(hex: 0xD6D6DE)

                            if firePressed {
                                let glowCol = localCharge > 0.2 ? Color(hex: 0xFACC15) : c.accent
                                let gR = outerR * 1.45
                                ctx.fill(
                                    Path(ellipseIn: CGRect(x: cx - gR, y: cy - gR, width: gR * 2, height: gR * 2)),
                                    with: .radialGradient(
                                        Gradient(colors: [glowCol.opacity(0.48 + localCharge * 0.35), .clear]),
                                        center: CGPoint(x: cx, y: cy),
                                        startRadius: 0,
                                        endRadius: gR
                                    )
                                )
                            }

                            ctx.stroke(
                                Path(ellipseIn: CGRect(x: cx - outerR, y: cy - outerR, width: outerR * 2, height: outerR * 2)),
                                with: .color(trackCol),
                                lineWidth: 4
                            )

                            if localCharge > 0.02 {
                                var arc = Path()
                                arc.addArc(
                                    center: CGPoint(x: cx, y: cy),
                                    radius: outerR,
                                    startAngle: .degrees(-90),
                                    endAngle: .degrees(-90 + 360 * min(1, max(0, localCharge))),
                                    clockwise: false
                                )
                                ctx.stroke(
                                    arc,
                                    with: .color(localCharge >= 0.95 ? Color(hex: 0xFACC15) : Color(hex: 0xFF7A45)),
                                    style: StrokeStyle(lineWidth: 4.5, lineCap: .round)
                                )
                            }

                            let coreColor: Color = localCharge >= 0.95
                                ? Color(hex: 0xFACC15)
                                : (localCharge > 0.20 ? Color(hex: 0xFF7A2F) : c.accent)
                            ctx.fill(
                                Path(ellipseIn: CGRect(x: cx - coreR, y: cy - coreR, width: coreR * 2, height: coreR * 2)),
                                with: .color(coreColor)
                            )
                        }

                        VStack(spacing: 1) {
                            Text(localCharge >= 0.95 ? "MAX!" : (isChargingNow ? "\(Int(localCharge * 100))%" : "FIRE"))
                                .font(ConnektFont.heading)
                                .fontWeight(.bold)
                                .foregroundColor(btnTextColor)
                            Text(isChargingNow ? "CANNON" : "TAP / HOLD")
                                .font(.custom("JetBrainsMono-Regular", size: 9))
                                .foregroundColor(btnTextColor.opacity(0.82))
                        }

                        DirectTouchOverlay(
                            onTouch: { _, _, first in
                                guard first, !firePressed else { return }
                                firePressed = true
                                localCharge = 0
                                let downMs = ProcessInfo.processInfo.systemUptime * 1000
                                fireDownMs = downMs
                                chargeTask?.cancel()
                                chargeTask = Task {
                                    var sentLow = false
                                    var sentMid = false
                                    var sentMax = false
                                    var lastSendMs = 0.0
                                    var lastHumMs = 0.0
                                    while !Task.isCancelled {
                                        try? await Task.sleep(nanoseconds: 25_000_000)
                                        guard !Task.isCancelled else { break }
                                        let now = ProcessInfo.processInfo.systemUptime * 1000
                                        let held = now - downMs
                                        if held >= 210 {
                                            let p = min(1.0, max(0.05, (held - 170.0) / 860.0))
                                            await MainActor.run {
                                                localCharge = p
                                                if now - lastSendMs >= 45 {
                                                    lastSendMs = now
                                                    store.sendArenaCharge(p)
                                                }
                                                if !sentLow && p >= 0.20 {
                                                    sentLow = true
                                                    triggerGameHaptic("charge_low")
                                                } else if !sentMid && p >= 0.55 {
                                                    sentMid = true
                                                    triggerGameHaptic("charge_mid")
                                                } else if !sentMax && p >= 0.95 {
                                                    sentMax = true
                                                    lastHumMs = now
                                                    triggerGameHaptic("charge_max")
                                                } else if sentMax && now - lastHumMs >= 240 {
                                                    lastHumMs = now
                                                    triggerGameHaptic("charge_hum")
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                            onEnd: {
                                guard firePressed else { return }
                                chargeTask?.cancel()
                                chargeTask = nil
                                let held = ProcessInfo.processInfo.systemUptime * 1000 - fireDownMs
                                let firePower = held < 210 ? 0.0 : max(0.40, localCharge)
                                firePressed = false
                                localCharge = 0
                                store.sendArenaFire(power: firePower)
                                triggerGameHaptic(firePower >= 0.35 ? "cannon" : "shot")
                            }
                        )
                    }
                    .frame(width: rightW, height: deckGeo.size.height)
                    .background(c.surface)
                    .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 16, style: .continuous)
                            .stroke(
                                localCharge >= 0.95 ? Color(hex: 0xFACC15) : (firePressed ? c.accent.opacity(0.75) : c.border),
                                lineWidth: 1
                            )
                    )
                }
            }
            .frame(height: 172)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .background(c.bg)
        .onAppear {
            joyActive = false
            joyVx = 0
            joyVy = 0
            firePressed = false
            localCharge = 0
            engine.ships.removeAll()
            engine.bullets.removeAll()
            engine.particles.removeAll()
            engine.rings.removeAll()
            engine.popups.removeAll()
            engine.shake = 0
            engine.lastSeqHandled = 0
        }
        .onDisappear {
            chargeTask?.cancel()
            chargeTask = nil
            joyActive = false
            joyVx = 0
            joyVy = 0
            firePressed = false
            localCharge = 0
            store.sendArenaVel(vx: 0, vy: 0)
            store.sendArenaCharge(0)
        }
    }
}

// MARK: - Neon Pong 60fps Engine & View (1:1 Parity with Android NeonPongScreen)

private final class PongRenderEngine {
    var smoothedPads: [String: Double] = [:]
    var ballX: Double = 0.5
    var ballY: Double = 0.5
    var ballVx: Double = 0
    var ballVy: Double = 0
    var ballHot: Double = 0
    var ballColorIdx: Int = 0
    var serveTimer: Double = 0.5
    var serveAngle: Double = 1.57
    var ballLastSeq: Int64 = -1
    var ballTrail: [(Double, Double)] = []

    var wallFlash: [Double] = [0, 0, 0, 0]
    var particles: [FxParticle] = []
    var rings: [FxRing] = []
    var popups: [FxPopup] = []
    var shake: Double = 0
    var lastSeqHandled: Int64 = 0
    var lastStepTime: TimeInterval = 0

    func consumeEvents(from snap: PongSnapshot, myPeerId: String) {
        guard snap.seq > lastSeqHandled else { return }
        lastSeqHandled = snap.seq
        for ev in snap.events {
            let col: Color
            if ev.kind == "smash" {
                col = Color(hex: 0xFACC15)
            } else if ev.kind == "wall" {
                col = Color(hex: 0x94A3B8)
            } else {
                col = pongColor(ev.colorIdx)
            }
            if ev.kind == "wall" && ev.colorIdx >= 0 && ev.colorIdx < 4 {
                wallFlash[ev.colorIdx] = 1.0
            }
            let count: Int
            switch ev.kind {
            case "goal": count = 26
            case "smash": count = 22
            case "hit": count = 12
            default: count = 6
            }
            let spMult = (ev.kind == "goal" || ev.kind == "smash") ? 1.35 : 0.85
            for _ in 0..<count {
                let a = Double.random(in: 0..<(2.0 * .pi))
                let sp = (0.12 + Double.random(in: 0...0.42)) * spMult
                let pCol = (ev.kind == "smash" && Double.random(in: 0...1) < 0.35) ? Color(hex: 0xFF5A1F) : col
                particles.append(
                    FxParticle(
                        x: ev.x,
                        y: ev.y,
                        vx: cos(a) * sp,
                        vy: sin(a) * sp,
                        life: 1.0,
                        color: pCol,
                        size: ((ev.kind == "goal" || ev.kind == "smash") ? 3.2 : 2.2) + Double.random(in: 0...2.4)
                    )
                )
            }
            if ev.kind != "wall" {
                let maxR = ev.kind == "goal" ? 0.28 : (ev.kind == "smash" ? 0.22 : 0.12)
                rings.append(FxRing(x: ev.x, y: ev.y, r: 0.02, maxR: maxR, life: 1.0, color: col))
            }
            switch ev.kind {
            case "goal":
                shake = min(1.2, shake + 0.95)
                popups.append(FxPopup(x: 0.5, y: 0.42, text: "GOAL +1!", color: col, life: 1.25))
            case "smash":
                shake = min(1.0, shake + 0.55)
                popups.append(FxPopup(x: ev.x, y: min(0.86, max(0.14, ev.y)), text: "SMASH!", color: Color(hex: 0xFACC15), life: 1.1))
            case "hit":
                shake = min(0.6, shake + 0.16)
            default:
                break
            }
            if ev.targetPeerId == myPeerId {
                triggerGameHaptic(ev.kind)
            }
        }
    }

    func step(now: TimeInterval, snap: PongSnapshot) {
        let dt = lastStepTime == 0 ? 0.016 : min(0.05, max(0.001, now - lastStepTime))
        lastStepTime = now

        var liveIds = Set<String>()
        let alphaPad = min(1.0, max(0.25, 1.0 - exp(-32.0 * dt)))
        for p in snap.paddles {
            liveIds.insert(p.peerId)
            let cur = smoothedPads[p.peerId] ?? p.pos
            smoothedPads[p.peerId] = cur + (p.pos - cur) * alphaPad
        }
        smoothedPads = smoothedPads.filter { liveIds.contains($0.key) }

        let srv = snap.ball
        if ballLastSeq != snap.seq {
            ballLastSeq = snap.seq
            ballVx = srv.vx
            ballVy = srv.vy
            ballHot = srv.hot
            ballColorIdx = srv.colorIdx
            serveTimer = srv.serveTimer
            serveAngle = srv.serveAngle
            let err = hypot(srv.x - ballX, srv.y - ballY)
            if srv.serveTimer > 0.02 || err > 0.14 {
                ballX = srv.x
                ballY = srv.y
                if srv.serveTimer > 0.02 { ballTrail.removeAll(keepingCapacity: true) }
            } else {
                ballX += (srv.x - ballX) * 0.45
                ballY += (srv.y - ballY) * 0.45
            }
        }
        if serveTimer <= 0.01 && snap.mode != "countdown" && snap.mode != "over" {
            ballX = min(0.988, max(0.012, ballX + ballVx * dt))
            ballY = min(0.988, max(0.012, ballY + ballVy * dt))
            ballTrail.append((ballX, ballY))
            while ballTrail.count > 16 { ballTrail.removeFirst() }
        }

        shake = max(0, shake - dt * 3.8)
        for k in 0..<4 { wallFlash[k] = max(0, wallFlash[k] - dt * 3.5) }
        let damp = exp(-2.5 * dt)
        for i in stride(from: particles.count - 1, through: 0, by: -1) {
            particles[i].x += particles[i].vx * dt
            particles[i].y += particles[i].vy * dt
            particles[i].vx *= damp
            particles[i].vy *= damp
            particles[i].life -= dt * 2.2
            if particles[i].life <= 0 { particles.remove(at: i) }
        }
        for i in stride(from: rings.count - 1, through: 0, by: -1) {
            rings[i].life -= dt * 2.6
            rings[i].r = 0.02 + (rings[i].maxR - 0.02) * (1.0 - rings[i].life)
            if rings[i].life <= 0 { rings.remove(at: i) }
        }
        for i in stride(from: popups.count - 1, through: 0, by: -1) {
            popups[i].y -= dt * 0.07
            popups[i].life -= dt * 1.4
            if popups[i].life <= 0 { popups.remove(at: i) }
        }
    }
}

struct NeonPongView: View {
    @EnvironmentObject private var store: DemoStore
    @Environment(\.connekt) private var c
    let onBack: () -> Void

    @State private var engine = PongRenderEngine()
    @State private var localPadPos: Double = 0.5
    @State private var trackActive: Bool = false
    @State private var lastPadSendMs: Double = 0

    private var myPad: PongPaddle? {
        store.pongState.paddles.first(where: { $0.peerId == store.peerId })
    }

    private var myColor: Color {
        myPad.map { pongColor($0.colorIdx) } ?? Color(hex: 0x38BDF8)
    }

    private var myEdge: Int {
        myPad?.edge ?? 1
    }

    private var myEdgeLabel: String {
        (myEdge >= 0 && myEdge < pongEdgeNames.count) ? pongEdgeNames[myEdge] : "WALL"
    }

    var body: some View {
        let snap = store.pongState
        let (wireText, wireTone) = gameTransportTag(store.connectionState)
        let ranked = snap.paddles.sorted { $0.score == $1.score ? $0.edge < $1.edge : $0.score > $1.score }
        let matchActive = snap.mode == "play" || snap.mode == "countdown"

        return VStack(spacing: 10) {
            // Row 1: Unified Apps header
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

                Text("/  Neon Pong")
                    .font(ConnektFont.heading)
                    .foregroundColor(c.text1)
                    .lineLimit(1)

                Spacer(minLength: 4)

                if snap.rttMs > 0.1 {
                    Tag(text: String(format: "%.0fms", snap.rttMs), tone: .success)
                }
                Tag(text: wireText, tone: wireTone)
            }

            // Row 2: Live wall defenders scoreboard + 7pt Match button
            HStack(spacing: 8) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        if ranked.isEmpty {
                            Tag(text: "Waiting for PC Hub court...", tone: .warning)
                        } else {
                            ForEach(ranked) { pl in
                                let col = pongColor(pl.colorIdx)
                                let isMe = pl.peerId == store.peerId
                                let edgeTxt = (pl.edge >= 0 && pl.edge < pongEdgeNames.count) ? pongEdgeNames[pl.edge] : "W"
                                HStack(spacing: 5) {
                                    Circle()
                                        .fill(col)
                                        .frame(width: 7, height: 7)
                                    Text(pl.name)
                                        .font(ConnektFont.caption)
                                        .foregroundColor(c.text1)
                                    Text(edgeTxt)
                                        .font(ConnektFont.monoXs)
                                        .foregroundColor(c.text3)
                                    Text("\(pl.score)")
                                        .font(ConnektFont.monoMed)
                                        .fontWeight(.semibold)
                                        .foregroundColor(c.text1)
                                }
                                .padding(.horizontal, 9)
                                .padding(.vertical, 5)
                                .background(c.surface)
                                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                                .overlay(
                                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                                        .stroke(isMe ? col.opacity(0.8) : c.border, lineWidth: isMe ? 1.2 : 1.0)
                                )
                            }
                        }
                    }
                }
                .frame(maxWidth: .infinity)

                Button {
                    store.sendPongCtl(matchActive ? "free" : "start")
                } label: {
                    Text(matchActive ? "End" : "7pt Match")
                        .font(ConnektFont.label)
                        .foregroundColor(c.text1)
                        .padding(.horizontal, 12)
                        .frame(height: 32)
                        .background(c.surface2)
                        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).stroke(c.border, lineWidth: 1))
                }
                .buttonStyle(.plain)
            }

            // 1:1 Neon Obsidian Pong Court Canvas
            GeometryReader { outer in
                let canvasSide = min(outer.size.width, outer.size.height)
                ZStack {
                    TimelineView(.animation(minimumInterval: 1.0 / 60.0)) { timeline in
                        let now = timeline.date.timeIntervalSince1970
                        Canvas { ctx, sz in
                            engine.consumeEvents(from: snap, myPeerId: store.peerId)
                            engine.step(now: now, snap: snap)

                            let side = min(sz.width, sz.height)
                            let sx = engine.shake > 0 ? (Double.random(in: -0.5...0.5)) * engine.shake * 10.0 : 0.0
                            let sy = engine.shake > 0 ? (Double.random(in: -0.5...0.5)) * engine.shake * 10.0 : 0.0
                            let tSec = now.truncatingRemainder(dividingBy: 60.0)
                            let center = CGPoint(x: side / 2 + sx, y: side / 2 + sy)

                            // Ambient purple/gold glow
                            let glowCol = engine.ballHot > 0.6 ? Color(hex: 0xFACC15, alpha: 0.095) : Color(hex: 0xC084FC, alpha: 0.09)
                            ctx.fill(
                                Path(CGRect(origin: .zero, size: sz)),
                                with: .radialGradient(
                                    Gradient(colors: [glowCol, .clear]),
                                    center: center,
                                    startRadius: 0,
                                    endRadius: side * 0.65
                                )
                            )

                            // Center ring + dashed crosshairs
                            let ringR = side * 0.16
                            ctx.stroke(
                                Path(ellipseIn: CGRect(x: center.x - ringR, y: center.y - ringR, width: ringR * 2, height: ringR * 2)),
                                with: .color(Color.white.opacity(0.07)),
                                lineWidth: 1.2
                            )
                            var hLine = Path()
                            hLine.move(to: CGPoint(x: side * 0.08 + sx, y: side * 0.5 + sy))
                            hLine.addLine(to: CGPoint(x: side * 0.92 + sx, y: side * 0.5 + sy))
                            var vLine = Path()
                            vLine.move(to: CGPoint(x: side * 0.5 + sx, y: side * 0.08 + sy))
                            vLine.addLine(to: CGPoint(x: side * 0.5 + sx, y: side * 0.92 + sy))
                            let crossStyle = StrokeStyle(lineWidth: 1, dash: [10, 12])
                            ctx.stroke(hLine, with: .color(Color.white.opacity(0.06)), style: crossStyle)
                            ctx.stroke(vLine, with: .color(Color.white.opacity(0.06)), style: crossStyle)

                            // Center Rally watermark
                            if snap.rally > 0 {
                                let label = String(format: "%02d", snap.rally)
                                let wmCol = snap.rally >= 8 ? Color(hex: 0xFACC15, alpha: 0.15) : Color.white.opacity(0.08)
                                let resolved = ctx.resolve(
                                    Text(label)
                                        .font(.system(size: side * 0.18, weight: .bold, design: .monospaced))
                                        .foregroundColor(wmCol)
                                )
                                ctx.draw(resolved, at: center, anchor: .center)
                            }

                            // 4 Edges (0=TOP, 1=BOT, 2=LEFT, 3=RIGHT): active dashed goal rail or solid glowing barrier
                            var edgeMap: [Int: PongPaddle] = [:]
                            for pl in snap.paddles where pl.edge >= 0 && pl.edge < 4 {
                                edgeMap[pl.edge] = pl
                            }
                            let segs: [(Double, Double, Double, Double)] = [
                                (0.05, 0.014, 0.95, 0.014), // 0: TOP
                                (0.05, 0.986, 0.95, 0.986), // 1: BOT
                                (0.014, 0.05, 0.014, 0.95), // 2: LEFT
                                (0.986, 0.05, 0.986, 0.95), // 3: RIGHT
                            ]
                            for e in 0..<4 {
                                let s = segs[e]
                                var edgePath = Path()
                                edgePath.move(to: CGPoint(x: s.0 * side + sx, y: s.1 * side + sy))
                                edgePath.addLine(to: CGPoint(x: s.2 * side + sx, y: s.3 * side + sy))
                                if let pl = edgeMap[e] {
                                    let col = pongColor(pl.colorIdx)
                                    let isMe = pl.peerId == store.peerId
                                    ctx.stroke(
                                        edgePath,
                                        with: .color(col.opacity(isMe ? 0.55 : 0.32)),
                                        style: StrokeStyle(lineWidth: isMe ? 2.4 : 1.6, dash: [12, 12])
                                    )
                                } else {
                                    let fl = engine.wallFlash[e]
                                    ctx.stroke(
                                        edgePath,
                                        with: .color(Color(hex: 0x94A3B8).opacity(min(1, 0.34 + fl * 0.64))),
                                        style: StrokeStyle(lineWidth: 2.6 + fl * 2.5, lineCap: .round)
                                    )
                                }
                            }

                            // Shockwave rings
                            for rg in engine.rings {
                                let r = rg.r * side
                                let cx = rg.x * side + sx
                                let cy = rg.y * side + sy
                                ctx.stroke(
                                    Path(ellipseIn: CGRect(x: cx - r, y: cy - r, width: r * 2, height: r * 2)),
                                    with: .color(rg.color.opacity(min(1, max(0, rg.life * 0.78)))),
                                    lineWidth: max(0.5, 2.4 * rg.life)
                                )
                            }

                            // Active Paddles (0=TOP, 1=BOT, 2=LEFT, 3=RIGHT)
                            for pl in snap.paddles {
                                let isMe = pl.peerId == store.peerId
                                let rawPos = (isMe && trackActive) ? localPadPos : (engine.smoothedPads[pl.peerId] ?? pl.pos)
                                let pos = min(0.94 - pl.halfLen, max(0.06 + pl.halfLen, rawPos))
                                let col = pl.smashGlow > 0.02 ? Color(hex: 0xFACC15) : pongColor(pl.colorIdx)
                                let isVert = pl.edge >= 2
                                let thick = 0.018 * side
                                let len = pl.halfLen * 2.0 * side
                                let cx = (pl.edge == 2 ? pongInset : (pl.edge == 3 ? 1.0 - pongInset : pos)) * side + sx
                                let cy = (pl.edge == 0 ? pongInset : (pl.edge == 1 ? 1.0 - pongInset : pos)) * side + sy

                                let glowR = len * 0.72
                                ctx.fill(
                                    Path(ellipseIn: CGRect(x: cx - glowR, y: cy - glowR, width: glowR * 2, height: glowR * 2)),
                                    with: .radialGradient(
                                        Gradient(colors: [col.opacity(pl.smashGlow > 0.02 ? 0.58 : 0.30), .clear]),
                                        center: CGPoint(x: cx, y: cy),
                                        startRadius: 0,
                                        endRadius: glowR
                                    )
                                )

                                let rx = isVert ? cx - thick / 2 : cx - len / 2
                                let ry = isVert ? cy - len / 2 : cy - thick / 2
                                let rw = isVert ? thick : len
                                let rh = isVert ? len : thick
                                ctx.fill(Path(roundedRect: CGRect(x: rx, y: ry, width: rw, height: rh), cornerRadius: thick / 2), with: .color(col))

                                let hiRect = CGRect(
                                    x: rx + (isVert ? thick * 0.28 : 6),
                                    y: ry + (isVert ? 6 : thick * 0.28),
                                    width: max(2, rw - (isVert ? thick * 0.56 : 12)),
                                    height: max(2, rh - (isVert ? 12 : thick * 0.56))
                                )
                                ctx.fill(Path(roundedRect: hiRect, cornerRadius: 3), with: .color(Color.white.opacity(pl.smashGlow > 0.02 ? 0.92 : 0.65)))

                                // Paddle nameplate
                                let labelText = isMe ? "\(pl.name) (YOU)" : pl.name
                                let resolved = ctx.resolve(
                                    Text(labelText)
                                        .font(.system(size: 10, weight: .bold))
                                        .foregroundColor(Color(hex: 0xE4E4EA))
                                )
                                switch pl.edge {
                                case 0: ctx.draw(resolved, at: CGPoint(x: cx, y: cy + thick + 8), anchor: .center)
                                case 1: ctx.draw(resolved, at: CGPoint(x: cx, y: cy - thick - 8), anchor: .center)
                                case 2: ctx.draw(resolved, at: CGPoint(x: cx + thick + 5, y: cy), anchor: .leading)
                                default: ctx.draw(resolved, at: CGPoint(x: cx - thick - 5, y: cy), anchor: .trailing)
                                }
                            }

                            // Neon Ball + serve dashed guide arrow + comet tail
                            let bx = engine.ballX * side + sx
                            let by = engine.ballY * side + sy
                            let br = pongBallRadius * side
                            let bCol = engine.ballHot > 0.7 ? Color(hex: 0xFACC15) : pongColor(engine.ballColorIdx)

                            if engine.serveTimer > 0.02 && snap.mode != "over" {
                                let pulse = min(0.95, max(0.20, 0.55 + sin(tSec * 15.0) * 0.35))
                                var arrow = Path()
                                arrow.move(to: CGPoint(x: bx, y: by))
                                arrow.addLine(to: CGPoint(x: bx + cos(engine.serveAngle) * side * 0.11, y: by + sin(engine.serveAngle) * side * 0.11))
                                ctx.stroke(arrow, with: .color(Color.white.opacity(pulse)), style: StrokeStyle(lineWidth: 2, dash: [8, 8]))
                            }

                            if engine.ballTrail.count > 1 {
                                for idx in 1..<engine.ballTrail.count {
                                    let frac = Double(idx) / Double(engine.ballTrail.count)
                                    let p0 = engine.ballTrail[idx - 1]
                                    let p1 = engine.ballTrail[idx]
                                    var seg = Path()
                                    seg.move(to: CGPoint(x: p0.0 * side + sx, y: p0.1 * side + sy))
                                    seg.addLine(to: CGPoint(x: p1.0 * side + sx, y: p1.1 * side + sy))
                                    ctx.stroke(
                                        seg,
                                        with: .color(bCol.opacity(frac * 0.74)),
                                        style: StrokeStyle(lineWidth: max(2, br * 1.6 * frac), lineCap: .round)
                                    )
                                }
                            }

                            let bHaloR = br * 3.0
                            ctx.fill(
                                Path(ellipseIn: CGRect(x: bx - bHaloR, y: by - bHaloR, width: bHaloR * 2, height: bHaloR * 2)),
                                with: .radialGradient(
                                    Gradient(colors: [bCol.opacity(0.85), .clear]),
                                    center: CGPoint(x: bx, y: by),
                                    startRadius: 0,
                                    endRadius: bHaloR
                                )
                            )
                            ctx.fill(Path(ellipseIn: CGRect(x: bx - br, y: by - br, width: br * 2, height: br * 2)), with: .color(bCol))
                            let bCoreR = br * 0.58
                            ctx.fill(Path(ellipseIn: CGRect(x: bx - bCoreR, y: by - bCoreR, width: bCoreR * 2, height: bCoreR * 2)), with: .color(.white))

                            // Sparks
                            for pt in engine.particles {
                                let r = max(0.5, pt.size * pt.life)
                                let px = pt.x * side + sx
                                let py = pt.y * side + sy
                                ctx.fill(Path(ellipseIn: CGRect(x: px - r, y: py - r, width: r * 2, height: r * 2)), with: .color(pt.color.opacity(min(1, max(0, pt.life)))))
                            }

                            // Popups
                            for pp in engine.popups {
                                let resolved = ctx.resolve(
                                    Text(pp.text)
                                        .font(.system(size: 13, weight: .bold, design: .monospaced))
                                        .foregroundColor(pp.color.opacity(min(1, max(0, pp.life))))
                                )
                                ctx.draw(resolved, at: CGPoint(x: pp.x * side + sx, y: pp.y * side + sy), anchor: .center)
                            }
                        }
                    }

                    // Top-left RALLY | BEST pill inside canvas
                    VStack {
                        HStack {
                            HStack(spacing: 6) {
                                Text("RALLY \(snap.rally)")
                                    .font(ConnektFont.monoXs)
                                    .foregroundColor(Color(hex: 0xF4F4F6))
                                Text("|")
                                    .font(ConnektFont.monoXs)
                                    .foregroundColor(Color.white.opacity(0.4))
                                Text("BEST \(snap.bestRally)")
                                    .font(ConnektFont.monoXs)
                                    .foregroundColor(Color(hex: 0xC084FC))
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 4)
                            .background(Color(hex: 0x0E0E12, alpha: 0.72))
                            .clipShape(Capsule())
                            .overlay(Capsule().stroke(Color.white.opacity(0.13), lineWidth: 1))
                            .padding(10)
                            Spacer()
                        }
                        Spacer()
                    }

                    // Center countdown or champion banner
                    if snap.mode == "countdown" || snap.mode == "over" {
                        VStack(spacing: 4) {
                            Text(snap.mode == "countdown" ? "\(max(1, snap.countdown))" : (snap.winner.isEmpty ? "FINISH" : snap.winner))
                                .font(ConnektFont.display)
                                .foregroundColor(Color(hex: 0xF4F4F6))
                            Text(snap.mode == "countdown" ? "DEFEND YOUR WALL" : "CHAMPION")
                                .font(ConnektFont.monoXs)
                                .foregroundColor(Color(hex: 0xC084FC))
                        }
                        .padding(.horizontal, 24)
                        .padding(.vertical, 14)
                        .background(Color(hex: 0x0A0A0E, alpha: 0.87))
                        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(Color(hex: 0xC084FC, alpha: 0.67), lineWidth: 1))
                    }
                }
                .frame(width: canvasSide, height: canvasSide)
                .background(Color(hex: 0x09090D))
                .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(c.borderStrong, lineWidth: 1.2))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }

            // Bottom Dual Control Deck (height: 136, 1.9 : 1.0 ratio)
            GeometryReader { deckGeo in
                let gap: CGFloat = 12
                let usableW = max(100, deckGeo.size.width - gap)
                let leftW = usableW * (1.9 / 2.9)
                let rightW = usableW - leftW
                let smashCd = myPad?.smashCd ?? 0
                let smashReady = smashCd <= 0.02
                let readyFrac = min(1.0, max(0.0, 1.0 - (smashCd / 1.05)))
                let hint: String = {
                    if myPad == nil && snap.paddles.count >= 4 {
                        return "SPECTATING (4/4 WALLS FULL)"
                    }
                    return myEdge >= 2 ? "\(myEdgeLabel) WALL  |  UP <-> DOWN" : "\(myEdgeLabel) WALL  |  <- SLIDE ->"
                }()

                HStack(spacing: gap) {
                    // LEFT: Wide Direct-Touch Neon Paddle Slider Track Card
                    ZStack(alignment: .topLeading) {
                        Canvas { ctx, sz in
                            let padX = sz.width * 0.10
                            let trackY = sz.height * 0.56
                            let trackW = sz.width - padX * 2
                            let railCol = c.isDark ? Color(hex: 0x2B2B34) : Color(hex: 0xD8D8E2)

                            ctx.fill(
                                Path(roundedRect: CGRect(x: padX, y: trackY - 7, width: trackW, height: 14), cornerRadius: 7),
                                with: .color(railCol)
                            )

                            let tickCol = c.isDark ? Color.white.opacity(0.27) : Color.black.opacity(0.27)
                            for q in 1...3 {
                                let tx = padX + trackW * (Double(q) / 4.0)
                                var tick = Path()
                                tick.move(to: CGPoint(x: tx, y: trackY - 14))
                                tick.addLine(to: CGPoint(x: tx, y: trackY + 14))
                                ctx.stroke(tick, with: .color(tickCol), lineWidth: 1)
                            }

                            let thumbPos = trackActive ? localPadPos : (myPad?.pos ?? localPadPos)
                            let cx = padX + trackW * min(0.94, max(0.06, thumbPos))
                            let knobW = min(76.0, max(44.0, trackW * 0.24))
                            let knobH: Double = 34.0
                            let glowR = knobW * 0.9

                            ctx.fill(
                                Path(ellipseIn: CGRect(x: cx - glowR, y: trackY - glowR, width: glowR * 2, height: glowR * 2)),
                                with: .radialGradient(
                                    Gradient(colors: [myColor.opacity(trackActive ? 0.45 : 0.22), .clear]),
                                    center: CGPoint(x: cx, y: trackY),
                                    startRadius: 0,
                                    endRadius: glowR
                                )
                            )
                            ctx.fill(
                                Path(roundedRect: CGRect(x: cx - knobW / 2, y: trackY - knobH / 2, width: knobW, height: knobH), cornerRadius: 12),
                                with: .color(myColor)
                            )
                            ctx.fill(
                                Path(roundedRect: CGRect(x: cx - knobW * 0.26, y: trackY - 3, width: knobW * 0.52, height: 6), cornerRadius: 3),
                                with: .color(Color.white.opacity(0.78))
                            )
                        }

                        Text(hint)
                            .font(ConnektFont.monoXs)
                            .foregroundColor(c.text2)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 9)

                        DirectTouchOverlay(
                            onTouch: { loc, sz, first in
                                let padMargin = sz.width * 0.10
                                let span = max(1, sz.width - padMargin * 2)
                                let norm = min(0.94, max(0.06, Double((loc.x - padMargin) / span)))
                                trackActive = true
                                localPadPos = norm
                                let nowMs = ProcessInfo.processInfo.systemUptime * 1000
                                if first || nowMs - lastPadSendMs >= 16 {
                                    lastPadSendMs = nowMs
                                    store.sendPongPad(norm)
                                }
                            },
                            onEnd: {
                                trackActive = false
                                store.sendPongPad(localPadPos)
                            }
                        )
                    }
                    .frame(width: leftW, height: deckGeo.size.height)
                    .background(c.surface)
                    .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 16, style: .continuous)
                            .stroke(trackActive ? myColor.opacity(0.7) : c.border, lineWidth: 1)
                    )

                    // RIGHT: Circular SMASH Power Surge Button Card
                    Button {
                        guard smashReady else { return }
                        store.sendPongSmash()
                        triggerGameHaptic("surge")
                    } label: {
                        ZStack {
                            Canvas { ctx, sz in
                                let cx = sz.width / 2
                                let cy = sz.height / 2
                                let outerR = min(sz.width, sz.height) * 0.39
                                let coreR = outerR * 0.82
                                let trackCol = c.isDark ? Color(hex: 0x2B2B33) : Color(hex: 0xD6D6DE)

                                ctx.stroke(
                                    Path(ellipseIn: CGRect(x: cx - outerR, y: cy - outerR, width: outerR * 2, height: outerR * 2)),
                                    with: .color(trackCol),
                                    lineWidth: 3.5
                                )
                                var arc = Path()
                                arc.addArc(
                                    center: CGPoint(x: cx, y: cy),
                                    radius: outerR,
                                    startAngle: .degrees(-90),
                                    endAngle: .degrees(-90 + 360 * readyFrac),
                                    clockwise: false
                                )
                                ctx.stroke(
                                    arc,
                                    with: .color(smashReady ? Color(hex: 0xFACC15) : c.accent),
                                    style: StrokeStyle(lineWidth: 4, lineCap: .round)
                                )
                                ctx.fill(
                                    Path(ellipseIn: CGRect(x: cx - coreR, y: cy - coreR, width: coreR * 2, height: coreR * 2)),
                                    with: .color(smashReady ? c.accent : (c.isDark ? Color(hex: 0x26262E) : Color(hex: 0xE5E5EC)))
                                )
                            }

                            VStack(spacing: 1) {
                                Text(smashReady ? "SMASH" : "WAIT")
                                    .font(ConnektFont.label)
                                    .fontWeight(.bold)
                                    .foregroundColor(smashReady ? c.onAccent : c.text3)
                                Text(smashReady ? "SURGE" : String(format: "%.1fs", smashCd))
                                    .font(.custom("JetBrainsMono-Regular", size: 9))
                                    .foregroundColor((smashReady ? c.onAccent : c.text3).opacity(0.8))
                            }
                        }
                        .frame(width: rightW, height: deckGeo.size.height)
                        .background(c.surface)
                        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 16, style: .continuous)
                                .stroke(smashReady ? c.accent.opacity(0.65) : c.border, lineWidth: 1)
                        )
                    }
                    .buttonStyle(.plain)
                }
            }
            .frame(height: 136)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .background(c.bg)
    }
}
