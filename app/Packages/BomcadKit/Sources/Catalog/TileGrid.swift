import Design
import SwiftUI

/// A section of a tile grid: an optional header over the names of its tiles.
struct TileSection: Identifiable {
    let title: String?
    let names: [String]
    var id: String { title ?? "" }
}

/// Tiles in sections, as many across as fit: click, ⌘-click, double-click, middle-click, the
/// arrow keys, and a context menu per tile.
struct TileGrid<Tile: View, Menu: View>: View {
    let sections: [TileSection]
    let selected: String?
    let minimumWidth: CGFloat
    var list = false
    let activate: (String, ClickIntent) -> Void
    @ViewBuilder let menu: (String) -> Menu
    @ViewBuilder let tile: (String, Bool) -> Tile

    @State private var columns = 2
    @FocusState private var focused: Bool

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVGrid(
                    columns: [GridItem(list ? .flexible() : .adaptive(minimum: minimumWidth), spacing: Spacing.s, alignment: .top)],
                    alignment: .leading,
                    spacing: list ? 1 : Spacing.m
                ) {
                    ForEach(sections) { section in
                        Section {
                            ForEach(section.names, id: \.self) { name in
                                tile(name, name == selected)
                                    .contentShape(.rect)
                                    .onTapGesture {
                                        focused = true
                                        activate(name, ClickIntent.current)
                                    }
                                    .onMiddleClick { activate(name, .openTab) }
                                    .contextMenu { menu(name) }
                                    .accessibilityAddTraits(name == selected ? [.isButton, .isSelected] : .isButton)
                                    .accessibilityAction { activate(name, .show) }
                                    .accessibilityAction(named: "Open in New Tab") { activate(name, .openTab) }
                                    .id(name)
                            }
                        } header: {
                            if let title = section.title {
                                SectionTitle(title)
                                    .padding(.horizontal, list ? 8 : 0)
                                    .padding(.bottom, list ? 3 : 0)
                            }
                        }
                    }
                }
                .padding(.horizontal, list ? 10 : Spacing.m)
                .padding(.bottom, Spacing.m)
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width in
                    let usable = width - 2 * Spacing.m + Spacing.s
                    columns = max(1, Int(usable / (minimumWidth + Spacing.s)))
                }
            }
            .focusable()
            .focused($focused)
            .focusEffectDisabled()
            .onKeyPress(keys: [.leftArrow, .rightArrow, .upArrow, .downArrow]) { press in
                let names = sections.flatMap(\.names)
                guard !names.isEmpty else { return .ignored }
                let next: Int?
                if let selected, let position = names.firstIndex(of: selected) {
                    let direction: GridMove = switch press.key {
                    case .leftArrow: .left
                    case .rightArrow: .right
                    case .upArrow: .up
                    default: .down
                    }
                    next = move(direction, from: position, sectionSizes: sections.map(\.names.count), columns: list ? 1 : columns)
                } else {
                    next = 0
                }
                guard let next else { return .handled }
                activate(names[next], .show)
                proxy.scrollTo(names[next])
                return .handled
            }
            .onChange(of: selected, initial: true) { _, selected in
                if let selected { proxy.scrollTo(selected) }
            }
        }
    }
}

/// A header over a section of a sidebar list, in the system's sidebar header style.
struct SectionTitle: View {
    let title: String

    init(_ title: String) {
        self.title = title
    }

    var body: some View {
        Text(title)
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(.secondary)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, Spacing.s)
            .accessibilityAddTraits(.isHeader)
    }
}
