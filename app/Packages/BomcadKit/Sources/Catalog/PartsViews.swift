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
    @AppStorage(PartsLayout.storageKey) private var layout: PartsLayout = .grid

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
    @AppStorage(PartsLayout.storageKey) private var layout: PartsLayout = .grid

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
                switch layout {
                case .grid: PartsGrid(model: model, sections: shown)
                case .list: PartsRows(model: model, sections: shown)
                }
            }
        }
    }
}

private struct PartsGrid: View {
    let model: CatalogModel
    let sections: [ShownSection]

    var body: some View {
        let items = Dictionary(sections.flatMap(\.items).map { ($0.name, $0) }, uniquingKeysWith: { first, _ in first })
        TileGrid(
            sections: sections.map { TileSection(title: $0.title, names: $0.items.map(\.name)) },
            selected: selectedName(for: model.tab.current, in: .parts),
            minimumWidth: 96,
            activate: { name, intent in items[name].map { model.activate($0, intent) } },
            menu: { name in items[name].map { PartMenu(model: model, item: $0) } },
            tile: { name, selected in
                if let item = items[name] {
                    PartTile(item: item, path: model.thumbPath(for: item), version: model.thumbVersions[name, default: 0], selected: selected)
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
            ThumbnailTile(path: path, version: version, label: item.title)
                .overlay {
                    if selected {
                        RoundedRectangle(cornerRadius: Radius.thumbnail)
                            .strokeBorder(.tint, lineWidth: 3)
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
        .accessibilityElement(children: .combine)
    }
}

private struct PartsRows: View {
    let model: CatalogModel
    let sections: [ShownSection]

    var body: some View {
        let items = Dictionary(sections.flatMap(\.items).map { ($0.name, $0) }, uniquingKeysWith: { first, _ in first })
        List(selection: model.selection(in: .parts) { name in items[name].map { model.view(for: $0) } }) {
            ForEach(sections) { section in
                Section(section.title) {
                    ForEach(section.items) { item in
                        PartRow(item: item, path: model.thumbPath(for: item), version: model.thumbVersions[item.name, default: 0])
                            .tag(item.name)
                            .onMiddleClick { model.activate(item, .openTab) }
                            .onAppear { model.want(item) }
                            .onDisappear { model.unwant(item) }
                    }
                }
            }
        }
        .listStyle(.sidebar)
        .contextMenu(forSelectionType: String.self) { names in
            if let item = names.first.flatMap({ items[$0] }) { PartMenu(model: model, item: item) }
        } primaryAction: { names in
            for item in names.compactMap({ items[$0] }) { model.activate(item, .openTab) }
        }
    }
}

private struct PartRow: View {
    let item: Item
    let path: String?
    let version: Int

    var body: some View {
        HStack(spacing: Spacing.s) {
            ThumbnailTile(path: path, version: version, label: item.title, cornerRadius: Radius.smallThumbnail)
                .frame(width: 40)
            VStack(alignment: .leading, spacing: 0) {
                Text(item.title).lineLimit(1)
                if let subtitle = item.subtitle {
                    Text(subtitle).idRole(beside: .body).lineLimit(1).truncationMode(.middle)
                }
            }
            Spacer(minLength: 0)
            PartMarks(item: item)
        }
        .accessibilityElement(children: .combine)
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
