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

/// The folder or company that supplies this area's contents.
public struct SidebarSource<Actions: View>: View {
    private let title: String
    private let name: String
    private let systemImage: String
    private let detail: String?
    private let actions: () -> Actions
    @State private var hovered = false

    public init(
        title: String, name: String, systemImage: String, detail: String? = nil,
        @ViewBuilder actions: @escaping () -> Actions
    ) {
        self.title = title
        self.name = name
        self.systemImage = systemImage
        self.detail = detail
        self.actions = actions
    }

    public var body: some View {
        Menu(content: actions) {
            HStack(spacing: 10) {
                Image(systemName: systemImage)
                    .font(.system(size: 15, weight: .medium))
                    .frame(width: 18)
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.caption.weight(.medium)).foregroundStyle(.secondary)
                    Text(name).font(.body.weight(.semibold))
                    if let detail, !detail.isEmpty {
                        Text(detail).font(.caption).foregroundStyle(.secondary)
                    }
                }
                .lineLimit(1)
                .truncationMode(.middle)
                Spacer(minLength: 0)
                Image(systemName: "chevron.down")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .background(Color.primary.opacity(hovered ? 0.05 : 0), in: .rect(cornerRadius: 8))
            .contentShape(.rect)
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .onHover { hovered = $0 }
        .accessibilityLabel(title)
        .accessibilityValue(name)
        .padding(.horizontal, 10)
        .padding(.bottom, 10)
    }
}

/// A destination beneath the sidebar's folder or company.
public struct SidebarDestination: View {
    private let title: String
    private let systemImage: String
    private let selected: Bool
    private let count: Int?
    private let action: () -> Void
    @State private var hovering = false

    public init(
        title: String, systemImage: String, selected: Bool, count: Int? = nil,
        action: @escaping () -> Void
    ) {
        self.title = title
        self.systemImage = systemImage
        self.selected = selected
        self.count = count
        self.action = action
    }

    public var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: systemImage)
                    .font(.system(size: 15, weight: .medium))
                    .frame(width: 18)
                    .foregroundStyle(selected ? Palette.marine : Color.secondary)
                    .accessibilityHidden(true)
                Text(title).font(.body.weight(.medium)).lineLimit(1)
                Spacer(minLength: 0)
                if let count {
                    Text(count.formatted())
                        .font(.callout.monospacedDigit())
                        .foregroundStyle(selected ? Palette.marine : Color.secondary)
                }
            }
            .padding(.horizontal, 10)
            .frame(height: 30)
            .background(selected ? Palette.marine.opacity(0.13) : Color.primary.opacity(hovering ? 0.05 : 0), in: .rect(cornerRadius: 8))
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .accessibilityLabel(title)
        .accessibilityValue(count.map { $0.formatted() } ?? "")
        .accessibilityAddTraits(selected ? [.isSelected] : [])
        .accessibilityRemoveTraits(selected ? [] : [.isSelected])
    }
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
