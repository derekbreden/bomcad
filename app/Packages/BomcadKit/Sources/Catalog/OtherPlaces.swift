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
    let check: ChecksReply.Check

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
            StateMark(check.state)
            Text(check.title)
                .lineLimit(2)
            Spacer(minLength: Spacing.xs)
            if let measured = check.measured?.displayText {
                Text(measured)
                    .numberRole()
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// Changes: newest first, models that just changed on disk before them.
struct ChangesPlace: View {
    let model: CatalogModel

    var body: some View {
        switch model.changes {
        case .loading:
            Waiting("Reading the changes")
        case .failed(let error):
            FailureState("Couldn't list the changes", error: error) { Task { await model.retry(.changes) } }
        case .loaded(let changes):
            let shown = changes.filter { model.searchQuery.matches([$0.title, $0.id]) }
            let views = Dictionary(changes.map { ($0.id, $0.shownView) }, uniquingKeysWith: { first, _ in first })
            if shown.isEmpty {
                NothingShown(model: model, place: .changes, title: "No changes")
            } else {
                List(selection: model.selection(in: .changes) { views[$0] }) {
                    ForEach(shown) { change in
                        ChangeRow(change: change)
                            .tag(change.id)
                            .onMiddleClick { model.open(change.shownView, .openTab) }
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
    let change: ChangesReply.Change

    var body: some View {
        HStack(spacing: Spacing.s) {
            HStack(spacing: Spacing.xxs) {
                ThumbnailTile(path: change.before, label: "Before", cornerRadius: Radius.smallThumbnail)
                ThumbnailTile(path: change.after, label: "After", cornerRadius: Radius.smallThumbnail)
            }
            .frame(width: 76)
            VStack(alignment: .leading, spacing: 0) {
                Text(change.title).lineLimit(2)
                Group {
                    if change.isJustNow {
                        Text("Just now")
                    } else if let date = change.parsedDate {
                        Text(date, format: .dateTime.month(.abbreviated).day().hour().minute())
                    } else if let date = change.date {
                        Text(date)
                    }
                }
                .font(.callout)
                .foregroundStyle(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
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
            let shown = guides.filter { model.searchQuery.matches([$0.title, $0.name]) }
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
    let guide: GuidesReply.Guide
    let selected: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            CachedImage(path: guide.cover) {
                Image(systemName: "doc.text")
                    .font(.title)
                    .foregroundStyle(.tertiary)
            }
            .aspectRatio(8.5 / 11, contentMode: .fit)
            .background(.fill.quaternary, in: .rect(cornerRadius: Radius.smallThumbnail))
            .overlay {
                if selected {
                    RoundedRectangle(cornerRadius: Radius.smallThumbnail)
                        .strokeBorder(.tint, lineWidth: 3)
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
        .accessibilityElement(children: .combine)
    }
}

/// Cost and Build: the one view each place opens.
struct SummaryPlace: View {
    let model: CatalogModel
    let place: Place

    var body: some View {
        let view = ViewSpec(view: place.rawValue)
        let title = place == .cost ? "What a unit costs" : "What stock covers"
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
