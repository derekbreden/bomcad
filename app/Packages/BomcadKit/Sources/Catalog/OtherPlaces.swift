import Design
import Engine
import SwiftUI

/// Checks: failing first, each with its mark, its name and what was measured.
struct ChecksPlace: View {
    let model: CatalogModel

    var body: some View {
        switch model.checks {
        case .loading:
            Waiting("Reading the checks")
        case .failed(let error):
            FailureState("Couldn't list the checks", error: error) { Task { await model.retry(.checks) } }
        case .loaded(let checks):
            let shown = checks.filter { model.searchQuery.matches([$0.title, $0.id]) }
            let views = Dictionary(checks.map { ($0.id, $0.shownView) }, uniquingKeysWith: { first, _ in first })
            if shown.isEmpty {
                NothingShown(model: model, place: .checks, title: "No checks")
            } else {
                List(selection: model.selection(in: .checks) { views[$0] }) {
                    ForEach(shown) { check in
                        CheckRow(check: check)
                            .tag(check.id)
                            .onMiddleClick { model.open(check.shownView, .openTab) }
                    }
                }
                .listStyle(.sidebar)
                .contextMenu(forSelectionType: String.self) { ids in
                    if let view = ids.first.flatMap({ views[$0] }) { ViewMenu(model: model, view: view) }
                } primaryAction: { ids in
                    for view in ids.compactMap({ views[$0] }) { model.open(view, .openTab) }
                }
            }
        }
    }
}

private struct CheckRow: View {
    let check: ChecksList.Check

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
            StateMark(check.state)
            VStack(alignment: .leading, spacing: 0) {
                Text(check.title)
                    .lineLimit(2)
                if let value {
                    Text(value)
                        .font(.callout)
                        .numberRole()
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
        }
        .openingRow(check.title, value: [check.state.title, value].compactMap { $0 }.joined(separator: ", "), hint: "Shows this check")
    }

    private var value: String? {
        switch check.state {
        case .measuring: "Measuring…"
        case .unmeasured: check.reason
        case .pass, .fail: check.measurementSummary
        }
    }
}

/// Changes: models that changed on disk since the engine last looked, as "Just now", then the
/// recorded changes, newest first.
struct ChangesPlace: View {
    let model: CatalogModel

    var body: some View {
        switch model.changes {
        case .loading:
            Waiting("Reading the changes")
        case .failed(let error):
            FailureState("Couldn't list the changes", error: error) { Task { await model.retry(.changes) } }
        case .loaded(let entries):
            let shown = entries.filter { model.searchQuery.matches($0.searchable) }
            let views = Dictionary(entries.map { ($0.id, $0.view) }, uniquingKeysWith: { first, _ in first })
            if shown.isEmpty {
                NothingShown(model: model, place: .changes, title: "No changes")
            } else {
                List(selection: model.selection(in: .changes) { views[$0] }) {
                    ForEach(shown) { entry in
                        ChangeRow(model: model, entry: entry)
                            .tag(entry.id)
                            .onMiddleClick { model.open(entry.view, .openTab) }
                    }
                }
                .listStyle(.sidebar)
                .contextMenu(forSelectionType: String.self) { ids in
                    if let view = ids.first.flatMap({ views[$0] }) { ViewMenu(model: model, view: view) }
                } primaryAction: { ids in
                    for view in ids.compactMap({ views[$0] }) { model.open(view, .openTab) }
                }
            }
        }
    }
}

private struct ChangeRow: View {
    let model: CatalogModel
    let entry: ChangeEntry

    var body: some View {
        HStack(spacing: Spacing.s) {
            pictures
                .frame(width: 76)
            VStack(alignment: .leading, spacing: 0) {
                Text(title).lineLimit(2)
                Group {
                    switch entry {
                    case .onDisk:
                        Text("Just now")
                    case .recorded(let change):
                        if let date = changeDate(change.date) {
                            Text(date, format: .dateTime.month(.abbreviated).day().hour().minute())
                        } else if let date = change.date {
                            Text(date)
                        }
                    }
                }
                .font(.callout)
                .foregroundStyle(.secondary)
            }
        }
        .openingRow(title, value: when, hint: "Shows this change")
    }

    /// When the change was, as the row says it.
    private var when: String? {
        switch entry {
        case .onDisk: "Just now"
        case .recorded(let change): changeDate(change.date)?.formatted(.dateTime.month(.abbreviated).day().hour().minute()) ?? change.date
        }
    }

    @ViewBuilder private var pictures: some View {
        switch entry {
        case .onDisk(let disk):
            let name = disk.name ?? disk.file
            HStack(spacing: Spacing.xxs) {
                if disk.previous == true {
                    EarlierThumbnail(model: model, name: name)
                }
                ThumbnailTile(
                    path: model.thumbPath(forName: name), version: model.thumbVersions[name, default: 0], label: "Now",
                    cornerRadius: Radius.smallThumbnail
                )
                // A row that stays listed after the file changes again is asked anew.
                .task(id: disk.modified) { model.want(name: name) }
            }
        case .recorded(let change):
            let pair = picturePairs(of: change).first
            HStack(spacing: Spacing.xxs) {
                ThumbnailTile(path: pair?.before, label: "Before", cornerRadius: Radius.smallThumbnail)
                ThumbnailTile(path: pair?.after, label: "After", cornerRadius: Radius.smallThumbnail)
            }
        }
    }

    private var title: String {
        switch entry {
        case .onDisk(let disk):
            disk.name.flatMap(model.title(ofPart:)) ?? (disk.file as NSString).lastPathComponent
        case .recorded(let change):
            change.title
        }
    }
}

/// Guides: their covers, as tiles.
struct GuidesPlace: View {
    let model: CatalogModel

    var body: some View {
        switch model.guides {
        case .loading:
            Waiting("Reading the guides")
        case .failed(let error):
            FailureState("Couldn't list the guides", error: error) { Task { await model.retry(.guides) } }
        case .loaded(let guides):
            let shown = guides.filter { model.searchQuery.matches([$0.title, $0.name, $0.summary]) }
            let byName = Dictionary(guides.map { ($0.name, $0) }, uniquingKeysWith: { first, _ in first })
            if shown.isEmpty {
                NothingShown(model: model, place: .guides, title: "No guides")
            } else {
                TileGrid(
                    sections: [TileSection(title: nil, names: shown.map(\.name))],
                    selected: selectedName(for: model.tab.current, in: .guides),
                    minimumWidth: 96,
                    activate: { name, intent in byName[name].map { model.open($0.shownView, intent) } },
                    menu: { name in
                        if let guide = byName[name] {
                            ViewMenu(model: model, view: guide.shownView, fileFromRoot: guide.name)
                        }
                    },
                    tile: { name, selected in
                        if let guide = byName[name] { GuideTile(guide: guide, selected: selected) }
                    })
                .padding(.top, Spacing.s)
            }
        }
    }
}

private struct GuideTile: View {
    let guide: GuidesList.Guide
    let selected: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            Cover(guide: guide)
                .overlay {
                    if selected {
                        RoundedRectangle(cornerRadius: Radius.thumbnail)
                            .strokeBorder(Palette.marine, lineWidth: 2)
                    }
                }
            Text(guide.title)
                .font(.callout)
                .lineLimit(2)
            if let pages = guide.pages {
                Text(pages == 1 ? "1 page" : "\(pages) pages")
                    .font(.footnote)
                    .numberRole()
                    .foregroundStyle(.secondary)
            }
        }
        .openingRow(guide.title, value: guide.pages.map { $0 == 1 ? "1 page" : "\($0) pages" }, hint: "Shows this guide")
    }
}

/// Cost and Build: the one view each place opens.
struct SummaryPlace: View {
    let model: CatalogModel
    let place: Place

    var body: some View {
        let view = ViewSpec(view: place.rawValue)
        let title = switch place {
        case .cost: "What a unit costs"
        case .books: "Private small-business Books"
        case .erp: "Enterprise ERP workbench"
        default: "What stock covers"
        }
        List(selection: model.selection(in: place) { _ in view }) {
            Label(title, systemImage: place.systemImage)
                .tag(place.rawValue)
                .onMiddleClick { model.open(view, .openTab) }
        }
        .listStyle(.sidebar)
        .contextMenu(forSelectionType: String.self) { _ in
            ViewMenu(model: model, view: view)
        } primaryAction: { _ in
            model.open(view, .openTab)
        }
    }
}

/// Open in New Tab, Copy Link and, for a file, Reveal in Finder.
struct ViewMenu: View {
    let model: CatalogModel
    let view: ViewSpec
    var fileFromRoot: String?

    var body: some View {
        Button("Open in New Tab") { model.tab.openTab(view) }
        Button("Copy Link") { model.tab.copyLink(view) }
        if let fileFromRoot {
            Divider()
            Button("Reveal in Finder") { model.reveal(pathFromRoot: fileFromRoot) }
        }
    }
}

/// A place with nothing to list, or nothing matching the search.
private struct NothingShown: View {
    let model: CatalogModel
    let place: Place
    let title: String

    var body: some View {
        if model.searchQuery.isEmpty {
            EmptyState(title, systemImage: place.systemImage)
        } else {
            ContentUnavailableView.search(text: model.query)
        }
    }
}
