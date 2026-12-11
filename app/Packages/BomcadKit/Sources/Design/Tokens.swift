import SwiftUI

/// A fixed colour the stage draws with, the same in light and dark.
public struct Swatch: ShapeStyle, Hashable, Sendable {
    public let red: Double
    public let green: Double
    public let blue: Double

    /// `hex` is `0xRRGGBB`.
    public init(hex: UInt32) {
        red = Double((hex >> 16) & 0xFF) / 255
        green = Double((hex >> 8) & 0xFF) / 255
        blue = Double(hex & 0xFF) / 255
    }

    public var color: Color { Color(.sRGB, red: red, green: green, blue: blue) }
    /// The components in sRGB, for a renderer.
    public var rgb: SIMD3<Float> { SIMD3(Float(red), Float(green), Float(blue)) }

    public func resolve(in environment: EnvironmentValues) -> Color { color }
}

/// Every colour bomcad chooses. The interface itself uses system colours and the person's accent.
public enum Palette {
    /// Radial stops at 0, ½ and 1, matching the stage presets in crates/render/src/plan.rs.
    public static let stageTop = Swatch(hex: 0xFCFDFD)
    public static let stageMiddle = Swatch(hex: 0xEFF3F5)
    public static let stageEdge = Swatch(hex: 0xDDE5EA)
    public static let stageDarkTop = Swatch(hex: 0x333A42)
    public static let stageDarkMiddle = Swatch(hex: 0x252B31)
    public static let stageDarkEdge = Swatch(hex: 0x181D22)
    /// Marks drawn over the stage backdrop, such as a placeholder glyph.
    public static let stageInk = Color.primary.opacity(0.48)

    /// What is selected on a stage.
    public static let selection = Swatch(hex: 0xFFB224)

    /// The two parts of a fit.
    public static let fitA = Swatch(hex: 0x3589AF)
    public static let fitB = Swatch(hex: 0xD17A49)

    /// Clearance between surfaces that meet.
    public static let clearanceCuts = Swatch(hex: 0xE5484D)
    public static let clearanceTight = Swatch(hex: 0xF5A524)
    public static let clearanceMeant = Swatch(hex: 0x30A46C)
    public static let clearanceLoose = Swatch(hex: 0x8DA4EF)

    /// Two versions of a model compared: what was added, and what was removed. Blue against
    /// orange, so they tell apart without red against green.
    public static let compareAdded = Swatch(hex: 0x38BDF8)
    public static let compareRemoved = Swatch(hex: 0xFB7C45)

    /// State: passes, fails, needs a look, could not be measured.
    public static let pass = Color.green
    public static let fail = Color.red
    public static let warning = Color.orange
    public static let unmeasured = Color.secondary
}

/// Distances between things, in points.
public enum Spacing {
    public static let xxs: CGFloat = 2
    public static let xs: CGFloat = 4
    public static let s: CGFloat = 8
    public static let m: CGFloat = 12
    public static let l: CGFloat = 16
    public static let xl: CGFloat = 24
}

/// Corner radii, in points.
public enum Radius {
    /// A thumbnail.
    public static let thumbnail: CGFloat = 8
    /// A small thumbnail in a list row.
    public static let smallThumbnail: CGFloat = 4
    /// The ring around a selected tile.
    public static let selection: CGFloat = 10
}

/// The shape of every thumbnail: width over height.
public let thumbnailAspectRatio: CGFloat = 4.0 / 3.0

extension View {
    /// The name of what a view shows.
    public func titleRole() -> some View {
        font(.title3.weight(.semibold))
    }

    /// An id: the monospaced face, one size down from `beside`, in the secondary colour.
    public func idRole(beside style: Font.TextStyle = .body) -> some View {
        font(Font.system(style.oneSizeDown, design: .monospaced)).foregroundStyle(.secondary)
    }

    /// Numbers that line up in a column.
    public func numberRole() -> some View {
        monospacedDigit()
    }
}

extension Font.TextStyle {
    /// The next smaller text style.
    public var oneSizeDown: Font.TextStyle {
        switch self {
        case .largeTitle: .title
        case .title: .title2
        case .title2: .title3
        case .title3: .body
        case .headline, .body: .callout
        case .callout: .subheadline
        case .subheadline: .footnote
        case .footnote: .caption
        default: .caption2
        }
    }
}
