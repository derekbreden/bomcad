import SwiftUI

// MARK: - Color Hex Helpers

public extension Color {
    /// Creates a `Color` from a 24-bit RGB hex integer (e.g. `0x171D21`).
    init(hex: UInt32, opacity: Double = 1.0) {
        let r = Double((hex >> 16) & 0xFF) / 255.0
        let g = Double((hex >> 8) & 0xFF) / 255.0
        let b = Double(hex & 0xFF) / 255.0
        self.init(.sRGB, red: r, green: g, blue: b, opacity: opacity)
    }

    /// Parses `#RRGGBB`, `RRGGBB`, `#RRGGBBAA`, or `0xRRGGBB` strings into a `Color`.
    init?(hexString: String) {
        var cleaned = hexString.trimmingCharacters(in: .whitespacesAndNewlines)
        if cleaned.hasPrefix("#") {
            cleaned.removeFirst()
        } else if cleaned.lowercased().hasPrefix("0x") {
            cleaned.removeFirst(2)
        }

        var value: UInt64 = 0
        guard Scanner(string: cleaned).scanHexInt64(&value) else {
            return nil
        }

        switch cleaned.count {
        case 6:
            let r = Double((value >> 16) & 0xFF) / 255.0
            let g = Double((value >> 8) & 0xFF) / 255.0
            let b = Double(value & 0xFF) / 255.0
            self.init(.sRGB, red: r, green: g, blue: b, opacity: 1.0)
        case 8:
            let r = Double((value >> 24) & 0xFF) / 255.0
            let g = Double((value >> 16) & 0xFF) / 255.0
            let b = Double((value >> 8) & 0xFF) / 255.0
            let a = Double(value & 0xFF) / 255.0
            self.init(.sRGB, red: r, green: g, blue: b, opacity: a)
        default:
            return nil
        }
    }
}

// MARK: - Design System Tokens

public enum BomcadTheme {
    // Surfaces
    public static let tabBarWell = Color(hex: 0x11161A)
    public static let windowBg = Color(hex: 0x171D21)
    public static let sidebarBg = Color(hex: 0x1A2126)
    public static let cardBg = Color(hex: 0x20282E)
    public static let cardHoverBg = Color(hex: 0x263038)
    public static let hairline = Color.white.opacity(0.08)
    public static let hairlineStrong = Color.white.opacity(0.14)

    // Neutral 3D Stage Backdrop
    public static let stageCenter = Color(hex: 0x75838B)
    public static let stageOuter = Color(hex: 0x4F5B62)
    public static let hudFill = Color(.sRGB, red: 13.0 / 255.0, green: 19.0 / 255.0, blue: 23.0 / 255.0, opacity: 0.72)
    public static let hudBorder = Color.white.opacity(0.11)

    // Typography Colors
    public static let textPrimary = Color(hex: 0xE9EEF0)
    public static let textSecondary = Color(hex: 0xA3B0B6)
    public static let textTertiary = Color(hex: 0x74838A)
    public static let linkBlue = Color(hex: 0x8CC4FF)

    // Accents & Status
    public static let accent = Color(hex: 0xFF7A3C)
    public static let accentHover = Color(hex: 0xFF8D57)
    public static let accentInk = Color(hex: 0x1D0E05)
    public static let okGreen = Color(hex: 0x3AD9A0)
    public static let warnAmber = Color(hex: 0xF5B642)
    public static let errorRed = Color(hex: 0xF05D5E)

    // Fit Pair Encoding
    public static let fitHostMagenta = Color(hex: 0xFA64CC)
    public static let fitMateTeal = Color(hex: 0x65DECF)

    // Radii & Spacing
    public static let cardRadius: CGFloat = 10
    public static let hudRadius: CGFloat = 10
    public static let chipRadius: CGFloat = 7

    /// Neutral slate radial gradient for 3D CAD and print playback stages.
    public static var stageGradient: RadialGradient {
        RadialGradient(
            colors: [stageCenter, stageOuter],
            center: .center,
            startRadius: 20,
            endRadius: 680
        )
    }

    // Typography Helpers
    public static func display(_ size: CGFloat = 22, weight: Font.Weight = .semibold) -> Font {
        .system(size: size, weight: weight, design: .default)
    }

    public static func body(_ size: CGFloat = 13, weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight, design: .default)
    }

    public static func mono(_ size: CGFloat = 12, weight: Font.Weight = .medium) -> Font {
        .system(size: size, weight: weight, design: .monospaced)
    }

    public static func statusColor(for status: String) -> Color {
        switch status.lowercased() {
        case "ok", "pass", "ready", "shipped", "verified", "connected", "running":
            return okGreen
        case "warn", "warning", "low", "tight", "loose", "in_progress", "order":
            return warnAmber
        case "error", "fail", "out", "short", "interference", "blocking":
            return errorRed
        default:
            return textSecondary
        }
    }

    // Static forwarding aliases for formatters
    public static func formatUSD(_ value: Double, decimals: Int = 2) -> String {
        guard value.isFinite else { return "$0.00" }
        let isNegative = value < 0
        let absValue = abs(value)
        let formatted = absValue.formatted(
            .number
                .grouping(.automatic)
                .precision(.fractionLength(decimals))
        )
        return isNegative ? "-$\(formatted)" : "$\(formatted)"
    }

    public static func formatDuration(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds > 0 else { return "0s" }
        let total = Int(seconds.rounded())
        let days = total / 86_400
        let hours = (total % 86_400) / 3_600
        let minutes = (total % 3_600) / 60
        let secs = total % 60

        if days > 0 {
            return hours > 0 ? "\(days)d \(hours)h" : "\(days)d"
        }
        if hours > 0 {
            return minutes > 0 ? "\(hours)h \(minutes)m" : "\(hours)h"
        }
        if minutes > 0 {
            return secs > 0 ? "\(minutes)m \(secs)s" : "\(minutes)m"
        }
        return "\(secs)s"
    }

    public static func formatMM(_ mm: Double, decimals: Int = 2, signed: Bool = false) -> String {
        guard mm.isFinite else { return "0.00 mm" }
        let signPrefix: String
        if signed && mm > 0 {
            signPrefix = "+"
        } else if mm < 0 {
            signPrefix = "-"
        } else {
            signPrefix = ""
        }
        let formatted = abs(mm).formatted(
            .number
                .grouping(.never)
                .precision(.fractionLength(decimals))
        )
        return "\(signPrefix)\(formatted) mm"
    }
}

// MARK: - Frosted HUD Surface Modifier

public struct FrostedHUDModifier: ViewModifier {
    public var cornerRadius: CGFloat
    public var paddingHorizontal: CGFloat
    public var paddingVertical: CGFloat

    public init(
        cornerRadius: CGFloat = BomcadTheme.hudRadius,
        paddingHorizontal: CGFloat = 10,
        paddingVertical: CGFloat = 6
    ) {
        self.cornerRadius = cornerRadius
        self.paddingHorizontal = paddingHorizontal
        self.paddingVertical = paddingVertical
    }

    public func body(content: Content) -> some View {
        content
            .padding(.horizontal, paddingHorizontal)
            .padding(.vertical, paddingVertical)
            .background {
                ZStack {
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .fill(.ultraThinMaterial)
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .fill(BomcadTheme.hudFill)
                }
            }
            .overlay {
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .strokeBorder(BomcadTheme.hudBorder, lineWidth: 1)
            }
            .shadow(color: Color.black.opacity(0.28), radius: 10, x: 0, y: 4)
    }
}

public extension View {
    func frostedHUD(
        cornerRadius: CGFloat = BomcadTheme.hudRadius,
        paddingHorizontal: CGFloat = 10,
        paddingVertical: CGFloat = 6
    ) -> some View {
        modifier(
            FrostedHUDModifier(
                cornerRadius: cornerRadius,
                paddingHorizontal: paddingHorizontal,
                paddingVertical: paddingVertical
            )
        )
    }
}

// MARK: - Monospace Badge

public struct MonospaceBadge: View {
    public let text: String
    public var tint: Color
    public var filled: Bool
    public var fontSize: CGFloat

    public init(
        _ text: String,
        tint: Color = BomcadTheme.textSecondary,
        filled: Bool = false,
        fontSize: CGFloat = 11
    ) {
        self.text = text
        self.tint = tint
        self.filled = filled
        self.fontSize = fontSize
    }

    public var body: some View {
        Text(text)
            .font(BomcadTheme.mono(fontSize, weight: .medium))
            .monospacedDigit()
            .foregroundStyle(filled ? BomcadTheme.accentInk : tint)
            .padding(.horizontal, 7)
            .padding(.vertical, 2.5)
            .background {
                RoundedRectangle(cornerRadius: 5, style: .continuous)
                    .fill(filled ? tint : tint.opacity(0.14))
            }
            .overlay {
                if !filled {
                    RoundedRectangle(cornerRadius: 5, style: .continuous)
                        .strokeBorder(tint.opacity(0.28), lineWidth: 1)
                }
            }
            .fixedSize(horizontal: true, vertical: true)
    }
}

// MARK: - Button Styles

public struct OrangePrimaryButtonStyle: ButtonStyle {
    public var compact: Bool

    public init(compact: Bool = false) {
        self.compact = compact
    }

    public func makeBody(configuration: Configuration) -> some View {
        BodyView(configuration: configuration, compact: compact)
    }

    private struct BodyView: View {
        let configuration: Configuration
        let compact: Bool
        @State private var isHovering = false
        @Environment(\.isEnabled) private var isEnabled

        var body: some View {
            configuration.label
                .font(.system(size: compact ? 12 : 13, weight: .semibold))
                .foregroundStyle(BomcadTheme.accentInk)
                .padding(.horizontal, compact ? 11 : 14)
                .padding(.vertical, compact ? 5.5 : 7.5)
                .background {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(backgroundColor)
                }
                .overlay {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(Color.white.opacity(configuration.isPressed ? 0.08 : 0.18), lineWidth: 1)
                }
                .opacity(isEnabled ? 1.0 : 0.45)
                .scaleEffect(configuration.isPressed ? 0.985 : 1.0)
                .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
                .animation(.easeOut(duration: 0.14), value: isHovering)
                .onHover { hovering in
                    isHovering = hovering
                }
        }

        private var backgroundColor: Color {
            if configuration.isPressed {
                return BomcadTheme.accent.opacity(0.86)
            }
            return isHovering ? BomcadTheme.accentHover : BomcadTheme.accent
        }
    }
}

public struct GlassChipButtonStyle: ButtonStyle {
    public var isSelected: Bool
    public var accentTint: Color
    public var compact: Bool

    public init(
        isSelected: Bool = false,
        accentTint: Color = BomcadTheme.accent,
        compact: Bool = false
    ) {
        self.isSelected = isSelected
        self.accentTint = accentTint
        self.compact = compact
    }

    public func makeBody(configuration: Configuration) -> some View {
        BodyView(
            configuration: configuration,
            isSelected: isSelected,
            accentTint: accentTint,
            compact: compact
        )
    }

    private struct BodyView: View {
        let configuration: Configuration
        let isSelected: Bool
        let accentTint: Color
        let compact: Bool
        @State private var isHovering = false
        @Environment(\.isEnabled) private var isEnabled

        var body: some View {
            configuration.label
                .font(.system(size: compact ? 11.5 : 12.5, weight: isSelected ? .semibold : .medium))
                .foregroundStyle(foregroundColor)
                .padding(.horizontal, compact ? 9 : 11)
                .padding(.vertical, compact ? 4.5 : 6)
                .background {
                    RoundedRectangle(cornerRadius: BomcadTheme.chipRadius, style: .continuous)
                        .fill(backgroundColor)
                }
                .overlay {
                    RoundedRectangle(cornerRadius: BomcadTheme.chipRadius, style: .continuous)
                        .strokeBorder(borderColor, lineWidth: 1)
                }
                .opacity(isEnabled ? 1.0 : 0.45)
                .scaleEffect(configuration.isPressed ? 0.985 : 1.0)
                .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
                .animation(.easeOut(duration: 0.14), value: isHovering)
                .onHover { hovering in
                    isHovering = hovering
                }
        }

        private var foregroundColor: Color {
            if isSelected {
                return BomcadTheme.textPrimary
            }
            return isHovering ? BomcadTheme.textPrimary : BomcadTheme.textSecondary
        }

        private var backgroundColor: Color {
            if isSelected {
                return accentTint.opacity(configuration.isPressed ? 0.28 : 0.20)
            }
            if configuration.isPressed {
                return Color.white.opacity(0.11)
            }
            return isHovering ? Color.white.opacity(0.08) : Color.white.opacity(0.04)
        }

        private var borderColor: Color {
            if isSelected {
                return accentTint.opacity(0.55)
            }
            return isHovering ? BomcadTheme.hairlineStrong : BomcadTheme.hairline
        }
    }
}

// MARK: - Numeric Formatters

/// Formats a USD currency amount with grouping separators (e.g. `$1,245.50`, `-$4.20`).
public func formatUSD(_ value: Double, decimals: Int = 2) -> String {
    BomcadTheme.formatUSD(value, decimals: decimals)
}

/// Formats a duration in seconds as a concise engineering time string (e.g. `2h 14m`, `18m 42s`, `9s`).
public func formatDuration(_ seconds: Double) -> String {
    BomcadTheme.formatDuration(seconds)
}

public func formatDuration(_ seconds: Float) -> String {
    BomcadTheme.formatDuration(Double(seconds))
}

public func formatDuration(_ seconds: Int) -> String {
    BomcadTheme.formatDuration(Double(seconds))
}

/// Formats a millimeter measurement (e.g. `12.50 mm`, `+0.25 mm`).
public func formatMM(_ mm: Double, decimals: Int = 2, signed: Bool = false) -> String {
    BomcadTheme.formatMM(mm, decimals: decimals, signed: signed)
}

public func formatMM(_ mm: Float, decimals: Int = 2, signed: Bool = false) -> String {
    BomcadTheme.formatMM(Double(mm), decimals: decimals, signed: signed)
}
