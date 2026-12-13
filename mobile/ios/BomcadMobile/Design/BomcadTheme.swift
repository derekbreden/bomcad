import SwiftUI
import BomcadMobileCore

public enum AppAppearanceMode: String, CaseIterable, Identifiable, Sendable {
    case system
    case light
    case dark

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .system: return "System"
        case .light: return "Light"
        case .dark: return "Dark"
        }
    }

    public var preferredColorScheme: ColorScheme? {
        switch self {
        case .system: return nil
        case .light: return .light
        case .dark: return .dark
        }
    }
}

public enum AppDensityMode: String, CaseIterable, Identifiable, Sendable {
    case comfortable
    case dense

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .comfortable: return "Comfortable"
        case .dense: return "Dense"
        }
    }
}

/// Visual tokens aligned with `app/DESIGN.md` and `web/erp/styles.css`.
enum BomcadTheme {
    /// Bomcad signature teal `#007A76`.
    static let accent = Color(red: 0.0, green: 0.478, blue: 0.463)
    /// Soft tinted surface for selected states.
    static let accentSoft = Color(red: 0.0, green: 0.478, blue: 0.463).opacity(0.14)

    // Fit / clearance semantic colors from `app/DESIGN.md`.
    static let interference = Color(red: 0.898, green: 0.282, blue: 0.302) // #E5484D
    static let tight = Color(red: 0.961, green: 0.647, blue: 0.141)        // #F5A524
    static let inRange = Color(red: 0.188, green: 0.643, blue: 0.424)      // #30A46C
    static let loose = Color(red: 0.553, green: 0.643, blue: 0.937)        // #8DA4EF

    static let selectionHighlight = Color(red: 1.0, green: 0.698, blue: 0.141) // #FFB224

    static func fitColor(for classification: EngineeringFitResult.Classification) -> Color {
        switch classification {
        case .interference: return interference
        case .contact: return tight
        case .clearance: return inRange
        case .surfaceOnly: return loose
        }
    }

    static func partKindColor(_ kind: String) -> Color {
        switch kind.lowercased() {
        case "assembly": return accent
        case "made": return .blue
        case "bought": return .orange
        case "tool": return .purple
        default: return .secondary
        }
    }
}

/// Crisp vector hexagon mark matching Bomcad's web/Mac brand mark.
struct BomcadBrandMark: View {
    var size: CGFloat = 32

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: size * 0.26, style: .continuous)
                .fill(BomcadTheme.accent)
            Image(systemName: "cube.transparent")
                .font(.system(size: size * 0.52, weight: .semibold))
                .foregroundStyle(.white)
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

struct StatusPill: View {
    let text: String
    var color: Color = BomcadTheme.accent
    var systemImage: String? = nil

    var body: some View {
        HStack(spacing: 4) {
            if let systemImage {
                Image(systemName: systemImage)
                    .font(.caption2.weight(.semibold))
            }
            Text(text)
                .font(.caption.weight(.medium))
                .lineLimit(1)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .foregroundStyle(color)
        .background(color.opacity(0.13), in: Capsule())
    }
}
