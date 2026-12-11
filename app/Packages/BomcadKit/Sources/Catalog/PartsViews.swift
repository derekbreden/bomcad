import Design
import Engine
import SwiftUI

/// How the parts are laid out: tiles, or a list with small thumbnails.
public enum PartsLayout: String, CaseIterable, Sendable {
    case grid
    case list

    /// The defaults key the sidebar reads and the View menu writes.
    public static let storageKey = Preferences.partsLayout

    public var title: String {
        switch self {
        case .grid: "As Tiles"
        case .list: "As List"
        }
    }
}

/// View › Parts as Tiles / as List.
public struct PartsLayoutCommands: Commands {
    @AppStorage(PartsLayout.storageKey) private var layout: PartsLayout = .list

    public init() {}

    public var body: some Commands {
        CommandGroup(after: .sidebar) {
            Picker("Parts", selection: $layout) {
                ForEach(PartsLayout.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            .pickerStyle(.inline)
        }
    }
}

/// The parts of the project, as tiles or as a list.
struct PartsPlace: View {
    let model: CatalogModel
    @AppStorage(PartsLayout.storageKey) private var layout: PartsLayout = .list

    var body: some View {
        switch model.parts {
        case .loading:
            Waiting("Reading the parts")
        case .failed(let error):
            FailureState("Couldn't list the parts", error: error) { Task { await model.retry(.parts) } }
        case .loaded(let sections):
            let shown = model.shownSections
            if shown.isEmpty {
                if model.searchQuery.isEmpty {
                    EmptyState("No parts", systemImage: Place.parts.systemImage, message: sections.isEmpty ? "No model files were found in this folder." : nil)
                } else {
                    ContentUnavailableView.search(text: model.query)
                }
            } else {
                PartsGrid(model: model, sections: shown, list: layout == .list)
            }
        }
    }
}

private struct PartsGrid: View {
    let model: CatalogModel
    let sections: [ShownSection]
    let list: Bool

    var body: some View {
        let items = Dictionary(sections.flatMap(\.items).map { ($0.name, $0) }, uniquingKeysWith: { first, _ in first })
        TileGrid(
            sections: sections.map { TileSection(title: $0.title, names: $0.items.map(\.name)) },
            selected: selectedName(for: model.tab.current, in: .parts, partIDs: Set(items.keys)),
            minimumWidth: 96, list: list,
            activate: { name, intent in items[name].map { model.activate($0, intent) } },
            menu: { name in items[name].map { PartMenu(model: model, item: $0) } },
            tile: { name, selected in
                if let item = items[name] {
                    let path = model.thumbPath(for: item)
                    let version = model.thumbVersions[name, default: 0]
                    Group {
                        if list {
                            PartRow(item: item, path: path, version: version, selected: selected)
                        } else {
                            PartTile(item: item, path: path, version: version, selected: selected)
                        }
                    }
                        .onAppear { model.want(item) }
                        .onDisappear { model.unwant(item) }
                }
            })
    }
}

private struct PartTile: View {
    let item: Item
    let path: String?
    let version: Int
    let selected: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            PartImage(item: item, path: path, version: version)
                .overlay {
                    if selected {
                        RoundedRectangle(cornerRadius: Radius.thumbnail)
                            .strokeBorder(Palette.marine, lineWidth: 2)
                    }
                }
            Text(item.title)
                .font(.callout)
                .lineLimit(2)
                .multilineTextAlignment(.leading)
            if item.subtitle != nil || item.hasMarks {
                HStack(spacing: Spacing.xs) {
                    if let subtitle = item.subtitle {
                        Text(subtitle)
                            .idRole(beside: .callout)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    Spacer(minLength: 0)
                    PartMarks(item: item)
                }
            }
        }
        .openingRow(item.title, value: partValue(item))
    }
}

/// What VoiceOver says of a part after its name: its id, and its marks.
private func partValue(_ item: Item) -> String {
    [item.subtitle, item.marks?.print == true ? "has a print" : nil, item.marks?.failing == true ? "a check fails" : nil]
        .compactMap { $0 }.joined(separator: ", ")
}

private struct PartRow: View {
    let item: Item
    let path: String?
    let version: Int
    let selected: Bool
    @State private var hovering = false

    var body: some View {
        HStack(spacing: 10) {
            PartImage(item: item, path: path, version: version, compact: true)
                .frame(width: 42, height: 32)
            VStack(alignment: .leading, spacing: 1) {
                Text(item.title)
                    .font(.body)
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
                if let subtitle = item.subtitle {
                    Text(subtitle)
                        .font(.system(.subheadline, design: .monospaced))
                        .foregroundStyle(selected ? Color.white.opacity(0.85) : Color.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Spacer(minLength: 0)
            PartMarks(item: item)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
        .foregroundStyle(selected ? Color.white : Color.primary)
        .background(selected ? Palette.enamel : Color.primary.opacity(hovering ? 0.06 : 0), in: .rect(cornerRadius: 9))
        .contentShape(.rect)
        .onHover { hovering = $0 }
        .help([item.title, item.subtitle].compactMap { $0 }.joined(separator: " · "))
        .openingRow(item.title, value: partValue(item))
    }
}

private struct PartMarks: View {
    let item: Item

    var body: some View {
        HStack(spacing: Spacing.xs) {
            if item.marks?.print == true {
                Image(systemName: "printer.fill")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .help("Has a print")
                    .accessibilityLabel("Has a print")
            }
            if item.marks?.failing == true {
                Circle()
                    .fill(Palette.fail)
                    .frame(width: 7, height: 7)
                    .help("A check fails")
                    .accessibilityLabel("A check fails")
            }
        }
    }
}

/// Open in New Tab, Copy Link, Reveal in Finder.
private struct PartMenu: View {
    let model: CatalogModel
    let item: Item

    var body: some View {
        let view = model.view(for: item)
        Button("Open in New Tab") { model.tab.openTab(view) }
        if item.marks?.print == true {
            Button("Show Print") { model.tab.show(ViewSpec(view: "print", name: item.name)) }
        }
        if item.views.contains("3d") {
            Button("Check Fit") { model.tab.show(ViewSpec(view: "fit", name: item.name)) }
        }
        if item.marks?.assembly == true {
            Button("Show Materials") { model.tab.show(ViewSpec(view: "build", name: item.name)) }
        }
        Button("Copy Link") { model.tab.copyLink(view) }
        Divider()
        Button("Reveal in Finder") { model.reveal(view) }
    }
}

extension Item {
    var hasMarks: Bool { marks?.print == true || marks?.failing == true }
}

/// What a place is waiting for, said plainly.
struct Waiting: View {
    let what: String

    init(_ what: String) {
        self.what = what
    }

    var body: some View {
        ProgressView { Text(what) }
            .controlSize(.small)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
