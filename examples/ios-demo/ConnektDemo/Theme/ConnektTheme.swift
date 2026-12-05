import SwiftUI

// MARK: - Palette & Semantic Tokens (docs/design-system.md)

struct ConnektPalette {
    let isDark: Bool

    let bg: Color
    let surface: Color
    let surface2: Color
    let surface3: Color
    let borderSubtle: Color
    let border: Color
    let borderStrong: Color

    let text1: Color
    let text2: Color
    let text3: Color

    let accent: Color
    let accentText: Color
    let accentSubtle: Color
    let onAccent: Color

    let success: Color
    let successBg: Color
    let warning: Color
    let warningBg: Color
    let danger: Color
    let dangerBg: Color
    let info: Color
    let infoBg: Color
    let purple: Color
    let purpleBg: Color

    static let dark = ConnektPalette(
        isDark: true,
        bg: Color(hex: 0x0E0E10),
        surface: Color(hex: 0x161619),
        surface2: Color(hex: 0x1D1D22),
        surface3: Color(hex: 0x27272D),
        borderSubtle: Color(hex: 0x202025),
        border: Color(hex: 0x27272D),
        borderStrong: Color(hex: 0x3A3A42),
        text1: Color(hex: 0xF4F4F6),
        text2: Color(hex: 0x9A9AA5),
        text3: Color(hex: 0x6E6E79),
        accent: Color(hex: 0xFF5A1F),
        accentText: Color(hex: 0xFF7A45),
        accentSubtle: Color(hex: 0xFF5A1F).opacity(0.14),
        onAccent: Color(hex: 0x1A0B04),
        success: Color(hex: 0x4ADE80),
        successBg: Color(hex: 0x22C55E).opacity(0.12),
        warning: Color(hex: 0xFACC15),
        warningBg: Color(hex: 0xEAB308).opacity(0.12),
        danger: Color(hex: 0xF87171),
        dangerBg: Color(hex: 0xEF4444).opacity(0.12),
        info: Color(hex: 0x60A5FA),
        infoBg: Color(hex: 0x3B82F6).opacity(0.12),
        purple: Color(hex: 0xC084FC),
        purpleBg: Color(hex: 0xC084FC).opacity(0.14)
    )

    static let light = ConnektPalette(
        isDark: false,
        bg: Color(hex: 0xFAFAFB),
        surface: Color(hex: 0xFFFFFF),
        surface2: Color(hex: 0xF4F4F6),
        surface3: Color(hex: 0xECECEF),
        borderSubtle: Color(hex: 0xECECEF),
        border: Color(hex: 0xDEDEE3),
        borderStrong: Color(hex: 0xC4C4CC),
        text1: Color(hex: 0x0E0E10),
        text2: Color(hex: 0x52525C),
        text3: Color(hex: 0x6E6E79),
        accent: Color(hex: 0xFF5A1F),
        accentText: Color(hex: 0xC2410C),
        accentSubtle: Color(hex: 0xFF5A1F).opacity(0.09),
        onAccent: Color(hex: 0xFFFFFF),
        success: Color(hex: 0x15803D),
        successBg: Color(hex: 0x22C55E).opacity(0.10),
        warning: Color(hex: 0xA16207),
        warningBg: Color(hex: 0xEAB308).opacity(0.10),
        danger: Color(hex: 0xDC2626),
        dangerBg: Color(hex: 0xEF4444).opacity(0.10),
        info: Color(hex: 0x2563EB),
        infoBg: Color(hex: 0x3B82F6).opacity(0.10),
        purple: Color(hex: 0x9333EA),
        purpleBg: Color(hex: 0x9333EA).opacity(0.10)
    )
}

private struct ConnektPaletteKey: EnvironmentKey {
    static let defaultValue: ConnektPalette = .dark
}

extension EnvironmentValues {
    var connekt: ConnektPalette {
        get { self[ConnektPaletteKey.self] }
        set { self[ConnektPaletteKey.self] = newValue }
    }
}

extension Color {
    init(hex: UInt32, alpha: Double = 1.0) {
        let r = Double((hex >> 16) & 0xFF) / 255.0
        let g = Double((hex >> 8) & 0xFF) / 255.0
        let b = Double(hex & 0xFF) / 255.0
        self.init(.sRGB, red: r, green: g, blue: b, opacity: alpha)
    }
}

// MARK: - Typography

enum ConnektFont {
    static let display = Font.custom("SpaceGrotesk-SemiBold", size: 34)
    static let title = Font.custom("SpaceGrotesk-SemiBold", size: 22)
    static let heading = Font.custom("Inter-SemiBold", size: 15)
    static let body = Font.custom("Inter-Regular", size: 14)
    static let bodySm = Font.custom("Inter-Regular", size: 13)
    static let label = Font.custom("Inter-Medium", size: 13)
    static let caption = Font.custom("Inter-Medium", size: 12)
    static let overline = Font.custom("Inter-SemiBold", size: 11)
    static let nav = Font.custom("Inter-Medium", size: 11)
    static let mono = Font.custom("JetBrainsMono-Regular", size: 13)
    static let monoMed = Font.custom("JetBrainsMono-Medium", size: 13)
    static let monoSm = Font.custom("JetBrainsMono-Regular", size: 12)
    static let monoXs = Font.custom("JetBrainsMono-Regular", size: 11)
    static let tag = Font.custom("JetBrainsMono-Medium", size: 10.5)
}

// MARK: - Brand Logo (V2 Duotone Link Mark + Space Grotesk Wordmark)

struct ConnektMark: View {
    var size: CGFloat = 22
    @Environment(\.connekt) private var c

    var body: some View {
        Canvas { ctx, sz in
            let s = min(sz.width, sz.height)
            let scale = s / 44.0
            let ox = (sz.width - 44.0 * scale) / 2.0
            let oy = (sz.height - 44.0 * scale) / 2.0
            let center = CGPoint(x: ox + 22 * scale, y: oy + 22 * scale)

            func loopPath(angleDeg: Double) -> Path {
                let rect = CGRect(x: -16 * scale, y: -7.5 * scale, width: 32 * scale, height: 15 * scale)
                let rounded = Path(roundedRect: rect, cornerRadius: 7.5 * scale)
                let t = CGAffineTransform(translationX: center.x, y: center.y)
                    .rotated(by: CGFloat(angleDeg * .pi / 180.0))
                return rounded.applying(t)
            }

            let strokeW = 3.6 * scale
            let haloW = 7.4 * scale
            let loopA = loopPath(angleDeg: 45)
            let loopB = loopPath(angleDeg: -45)

            // Loop A (graphite ink)
            ctx.stroke(loopA, with: .color(c.text1), lineWidth: strokeW)

            // Top/bottom weave halo so Loop B passes over Loop A at top/bottom
            let topBottomClip = Path { p in
                p.move(to: CGPoint(x: 0, y: 0))
                p.addLine(to: CGPoint(x: sz.width, y: 0))
                p.addLine(to: center)
                p.closeSubpath()
                p.move(to: CGPoint(x: 0, y: sz.height))
                p.addLine(to: CGPoint(x: sz.width, y: sz.height))
                p.addLine(to: center)
                p.closeSubpath()
            }
            ctx.drawLayer { layer in
                layer.clip(to: topBottomClip)
                layer.stroke(loopB, with: .color(c.bg), lineWidth: haloW)
            }

            // Loop B (ember accent)
            ctx.stroke(loopB, with: .color(c.accent), lineWidth: strokeW)

            // Left/right weave so Loop A passes over Loop B at left/right
            let leftRightClip = Path { p in
                p.move(to: CGPoint(x: 0, y: 0))
                p.addLine(to: CGPoint(x: 0, y: sz.height))
                p.addLine(to: center)
                p.closeSubpath()
                p.move(to: CGPoint(x: sz.width, y: 0))
                p.addLine(to: CGPoint(x: sz.width, y: sz.height))
                p.addLine(to: center)
                p.closeSubpath()
            }
            ctx.drawLayer { layer in
                layer.clip(to: leftRightClip)
                layer.stroke(loopA, with: .color(c.bg), lineWidth: haloW)
                layer.stroke(loopA, with: .color(c.text1), lineWidth: strokeW)
            }
        }
        .frame(width: size, height: size)
    }
}

struct ConnektLogo: View {
    var markSize: CGFloat = 22
    @Environment(\.connekt) private var c

    var body: some View {
        HStack(spacing: 8) {
            ConnektMark(size: markSize)
            Text("Connekt")
                .font(.custom("SpaceGrotesk-SemiBold", size: 18))
                .tracking(-0.3)
                .foregroundColor(c.text1)
                .fixedSize()
        }
    }
}

// MARK: - Core Design System Components

enum Tone {
    case neutral, accent, success, warning, danger, info, purple
}

struct Tag: View {
    let text: String
    var tone: Tone = .neutral
    @Environment(\.connekt) private var c

    private var colors: (Color, Color) {
        switch tone {
        case .neutral: return (c.surface2, c.text2)
        case .accent: return (c.accentSubtle, c.accentText)
        case .success: return (c.successBg, c.success)
        case .warning: return (c.warningBg, c.warning)
        case .danger: return (c.dangerBg, c.danger)
        case .info: return (c.infoBg, c.info)
        case .purple: return (c.purpleBg, c.purple)
        }
    }

    var body: some View {
        Text(text.uppercased())
            .font(ConnektFont.tag)
            .tracking(0.3)
            .foregroundColor(colors.1)
            .lineLimit(1)
            .fixedSize(horizontal: true, vertical: false)
            .padding(.horizontal, 7)
            .frame(height: 20)
            .background(colors.0)
            .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
    }
}

struct StatusDot: View {
    let color: Color
    var size: CGFloat = 8
    var pulse: Bool = false
    @State private var animating = false

    var body: some View {
        ZStack {
            if pulse {
                Circle()
                    .fill(color.opacity(animating ? 0.0 : 0.45))
                    .frame(width: animating ? size * 2.1 : size, height: animating ? size * 2.1 : size)
                    .animation(.easeOut(duration: 1.6).repeatForever(autoreverses: false), value: animating)
            }
            Circle()
                .fill(color)
                .frame(width: size, height: size)
        }
        .frame(width: size * 1.4, height: size * 1.4)
        .onAppear {
            if pulse { animating = true }
        }
    }
}

struct AppCard<Content: View>: View {
    var borderColor: Color? = nil
    var padding: CGFloat = 16
    @ViewBuilder var content: () -> Content
    @Environment(\.connekt) private var c

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            content()
        }
        .padding(padding)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(c.surface)
        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .stroke(borderColor ?? c.border, lineWidth: 1)
        )
    }
}

struct CardHeader<Trailing: View>: View {
    let title: String
    var subtitle: String? = nil
    @ViewBuilder var trailing: () -> Trailing
    @Environment(\.connekt) private var c

    init(title: String, subtitle: String? = nil, @ViewBuilder trailing: @escaping () -> Trailing = { EmptyView() }) {
        self.title = title
        self.subtitle = subtitle
        self.trailing = trailing
    }

    var body: some View {
        HStack(alignment: .center, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(ConnektFont.heading)
                    .foregroundColor(c.text1)
                    .lineLimit(1)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(ConnektFont.caption)
                        .foregroundColor(c.text2)
                        .lineLimit(2)
                }
            }
            Spacer(minLength: 4)
            trailing()
        }
    }
}

struct ConnektDivider: View {
    @Environment(\.connekt) private var c

    var body: some View {
        Rectangle()
            .fill(c.borderSubtle)
            .frame(height: 1)
    }
}

struct FieldLabel: View {
    let text: String
    @Environment(\.connekt) private var c

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .font(ConnektFont.caption)
            .foregroundColor(c.text2)
    }
}

struct Overline: View {
    let text: String
    @Environment(\.connekt) private var c

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text.uppercased())
            .font(ConnektFont.overline)
            .tracking(0.7)
            .foregroundColor(c.text3)
    }
}

struct StatColumn: View {
    let label: String
    let value: String
    @Environment(\.connekt) private var c

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(ConnektFont.caption)
                .foregroundColor(c.text3)
                .lineLimit(1)
            Text(value)
                .font(ConnektFont.monoMed)
                .monospacedDigit()
                .foregroundColor(c.text1)
                .lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

// MARK: - Device Platform Icon & Label (iOS / Android / Web)

enum DevicePlatformKind {
    case ios, android, web, pc, other

    static func from(_ raw: String) -> DevicePlatformKind {
        switch raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "ios", "iphone", "ipad", "apple": return .ios
        case "android": return .android
        case "web", "browser", "h5": return .web
        case "pc", "desktop", "hub", "macos", "windows", "linux": return .pc
        default: return .other
        }
    }

    var label: String {
        switch self {
        case .ios: return "iOS"
        case .android: return "Android"
        case .web: return "Web"
        case .pc: return "PC"
        case .other: return "Device"
        }
    }
}

struct PlatformIcon: View {
    let platform: String
    var size: CGFloat = 14
    var color: Color? = nil
    @Environment(\.connekt) private var c

    var body: some View {
        let kind = DevicePlatformKind.from(platform)
        let fg = color ?? c.text2
        switch kind {
        case .ios:
            Image(systemName: "apple.logo")
                .font(.system(size: size, weight: .medium))
                .foregroundColor(fg)
                .frame(width: size + 2, height: size + 2)
        case .android:
            Canvas { ctx, sz in
                let s = min(sz.width, sz.height) / 24.0
                let ox = (sz.width - 24 * s) / 2
                let oy = (sz.height - 24 * s) / 2

                // Two antennae
                var ant = Path()
                ant.move(to: CGPoint(x: ox + 7.2 * s, y: oy + 5.2 * s))
                ant.addLine(to: CGPoint(x: ox + 9.4 * s, y: oy + 9.0 * s))
                ant.move(to: CGPoint(x: ox + 16.8 * s, y: oy + 5.2 * s))
                ant.addLine(to: CGPoint(x: ox + 14.6 * s, y: oy + 9.0 * s))
                ctx.stroke(ant, with: .color(fg), style: StrokeStyle(lineWidth: 1.9 * s, lineCap: .round))

                // Dome head outline + subtle fill
                var dome = Path()
                dome.addArc(
                    center: CGPoint(x: ox + 12 * s, y: oy + 16.2 * s),
                    radius: 7.4 * s,
                    startAngle: .degrees(180),
                    endAngle: .degrees(0),
                    clockwise: false
                )
                dome.addLine(to: CGPoint(x: ox + 19.4 * s, y: oy + 18.2 * s))
                dome.addLine(to: CGPoint(x: ox + 4.6 * s, y: oy + 18.2 * s))
                dome.closeSubpath()
                ctx.stroke(dome, with: .color(fg), style: StrokeStyle(lineWidth: 1.85 * s, lineCap: .round, lineJoin: .round))

                // Two eyes
                let er = 1.15 * s
                ctx.fill(Path(ellipseIn: CGRect(x: ox + 9.1 * s - er, y: oy + 14.2 * s - er, width: er * 2, height: er * 2)), with: .color(fg))
                ctx.fill(Path(ellipseIn: CGRect(x: ox + 14.9 * s - er, y: oy + 14.2 * s - er, width: er * 2, height: er * 2)), with: .color(fg))
            }
            .frame(width: size + 2, height: size + 2)
        case .web:
            Image(systemName: "globe")
                .font(.system(size: size, weight: .medium))
                .foregroundColor(fg)
                .frame(width: size + 2, height: size + 2)
        case .pc:
            Image(systemName: "desktopcomputer")
                .font(.system(size: size, weight: .medium))
                .foregroundColor(fg)
                .frame(width: size + 2, height: size + 2)
        case .other:
            Image(systemName: "iphone")
                .font(.system(size: size, weight: .medium))
                .foregroundColor(fg)
                .frame(width: size + 2, height: size + 2)
        }
    }
}

func formatPlatformDevice(platform: String, device: String) -> String {
    let label = DevicePlatformKind.from(platform).label
    let clean = device.trimmingCharacters(in: .whitespacesAndNewlines)
    if clean.isEmpty || clean.caseInsensitiveCompare(label) == .orderedSame {
        return label
    }
    return "\(label) \u{00B7} \(clean)"
}

struct Chip: View {
    let label: String
    var systemImage: String? = nil
    var platformIcon: String? = nil
    var selected: Bool = false
    var small: Bool = false
    let action: () -> Void
    @Environment(\.connekt) private var c

    var body: some View {
        Button(action: action) {
            HStack(spacing: 5) {
                if let platformIcon {
                    PlatformIcon(platform: platformIcon, size: small ? 11 : 12, color: selected ? c.accentText : c.text2)
                } else if let systemImage {
                    Image(systemName: systemImage)
                        .font(.system(size: small ? 11 : 12, weight: .medium))
                }
                Text(label)
                    .font(small ? ConnektFont.caption : ConnektFont.label)
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
            }
            .foregroundColor(selected ? c.accentText : c.text2)
            .padding(.horizontal, small ? 10 : 12)
            .frame(height: small ? 28 : 32)
            .background(selected ? c.accentSubtle : c.surface2)
            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .stroke(selected ? c.accent.opacity(0.45) : c.border, lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
    }
}

struct SegmentedControl: View {
    let options: [String]
    let selectedIndex: Int
    var mono: Bool = false
    let onSelect: (Int) -> Void
    @Environment(\.connekt) private var c

    var body: some View {
        HStack(spacing: 2) {
            ForEach(Array(options.enumerated()), id: \.offset) { idx, title in
                let isSel = idx == selectedIndex
                Button {
                    withAnimation(.easeInOut(duration: 0.16)) {
                        onSelect(idx)
                    }
                } label: {
                    Text(title)
                        .font(mono ? ConnektFont.monoSm : ConnektFont.caption)
                        .fontWeight(isSel ? .semibold : .medium)
                        .foregroundColor(isSel ? c.text1 : c.text2)
                        .lineLimit(1)
                        .minimumScaleFactor(0.85)
                        .frame(maxWidth: .infinity)
                        .frame(height: 28)
                        .background(isSel ? (c.isDark ? c.surface3 : c.surface) : Color.clear)
                        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                        .shadow(color: isSel && !c.isDark ? Color.black.opacity(0.06) : .clear, radius: 2, y: 1)
                }
                .buttonStyle(.plain)
            }
        }
        .padding(2)
        .frame(height: 32)
        .background(c.surface2)
        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .stroke(c.borderSubtle, lineWidth: 1)
        )
    }
}

struct PrimaryButton: View {
    let title: String
    var systemImage: String? = nil
    var enabled: Bool = true
    var height: CGFloat = 44
    let action: () -> Void
    @Environment(\.connekt) private var c

    var body: some View {
        Button(action: action) {
            HStack(spacing: 7) {
                if let systemImage {
                    Image(systemName: systemImage)
                        .font(.system(size: 14, weight: .semibold))
                }
                Text(title)
                    .font(ConnektFont.heading)
                    .lineLimit(1)
                    .minimumScaleFactor(0.85)
            }
            .foregroundColor(enabled ? c.onAccent : c.text3)
            .frame(maxWidth: .infinity)
            .frame(height: height)
            .background(enabled ? c.accent : c.surface3)
            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
    }
}

struct SecondaryButton: View {
    let title: String
    var systemImage: String? = nil
    var danger: Bool = false
    var enabled: Bool = true
    var height: CGFloat = 38
    let action: () -> Void
    @Environment(\.connekt) private var c

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                if let systemImage {
                    Image(systemName: systemImage)
                        .font(.system(size: 13, weight: .medium))
                }
                Text(title)
                    .font(ConnektFont.label)
                    .lineLimit(1)
                    .minimumScaleFactor(0.85)
            }
            .foregroundColor(danger ? c.danger : (enabled ? c.text1 : c.text3))
            .frame(maxWidth: .infinity)
            .frame(height: height)
            .background(danger ? c.dangerBg : c.surface2)
            .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .stroke(danger ? c.danger.opacity(0.4) : c.border, lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
    }
}

struct ConnektTextField: View {
    @Binding var text: String
    var placeholder: String
    var mono: Bool = false
    @Environment(\.connekt) private var c

    var body: some View {
        TextField(
            "",
            text: $text,
            prompt: Text(placeholder).foregroundColor(c.text3)
        )
        .font(mono ? ConnektFont.monoSm : ConnektFont.bodySm)
        .foregroundColor(c.text1)
        .textInputAutocapitalization(.never)
        .autocorrectionDisabled()
        .padding(.horizontal, 12)
        .frame(height: 38)
        .background(c.surface2)
        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .stroke(c.border, lineWidth: 1)
        )
    }
}

struct IconActionButton: View {
    let systemImage: String
    var tint: Color? = nil
    let action: () -> Void
    @Environment(\.connekt) private var c

    var body: some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 16, weight: .medium))
                .foregroundColor(tint ?? c.text2)
                .frame(width: 36, height: 36)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}
