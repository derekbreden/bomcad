import Engine
import SwiftUI

extension Palette {
    public static let marine = Color(nsColor: NSColor(name: nil) { appearance in
        if appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua {
            return NSColor(srgbRed: 0.34, green: 0.86, blue: 0.80, alpha: 1)
        }
        return NSColor(srgbRed: 0.00, green: 0.40, blue: 0.39, alpha: 1)
    })
    public static let enamel = Swatch(hex: 0x007A76).color
}

/// An action written as a link, in the accent teal.
public struct MarineLink: ButtonStyle {
    public init() {}

    public func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(Palette.marine)
            .opacity(configuration.isPressed ? 0.6 : 1)
            .contentShape(.rect)
            .pointerStyle(.link)
    }
}

extension Item {
    public var kindSymbol: String {
        switch kind {
        case "assembly": "square.3.layers.3d"
        case "made": "cube"
        case "bought": "shippingbox"
        case "tool": "wrench.and.screwdriver"
        default: "doc"
        }
    }

    public var kindLabel: String {
        switch kind {
        case "made": "Made part"
        case "bought": "Purchased part"
        default: kind.capitalized
        }
    }
}

/// A part without geometry has its own catalog symbol and never waits for a render.
public struct PartImage: View {
    let item: Item
    let path: String?
    let version: Int
    let compact: Bool

    public init(item: Item, path: String?, version: Int, compact: Bool = false) {
        self.item = item
        self.path = path
        self.version = version
        self.compact = compact
    }

    public var body: some View {
        if item.views.isEmpty && path == nil {
            RoundedRectangle(cornerRadius: compact ? 6 : Radius.thumbnail)
                .fill(.quinary)
                .aspectRatio(thumbnailAspectRatio, contentMode: .fit)
                .overlay {
                    Image(systemName: item.kindSymbol)
                        .font(compact ? .body : .title2)
                        .foregroundStyle(.secondary)
                }
                .accessibilityLabel(item.kindLabel)
        } else {
            ThumbnailTile(path: path, version: version, label: item.title, cornerRadius: compact ? 6 : Radius.thumbnail)
        }
    }
}
