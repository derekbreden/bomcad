import AppKit
import Design
import Engine
import SwiftUI

/// Every change, newest first: models that changed on disk since the app last looked, then
/// the recorded changes.
struct ChangesPage: View {
    let tab: TabModel
    @Environment(\.requests) private var injected
    @State private var list: Loadable<ChangesList> = .loading
    @State private var query = ""
    @State private var selected: String?
    @State private var titles: [String: String] = [:]

    private var requests: PageRequests { PageRequests(injected: injected, tab: tab) }

    var body: some View {
        Group {
            switch list {
            case .loading:
                Waiting("Reading the changes")
            case .failed(let error):
                FailureState("Couldn't read the changes", error: error) { Task { await reload(clearing: true) } }
            case .loaded(let list) where list.changes.isEmpty && list.onDisk.isEmpty:
                EmptyState(
                    "No changes", systemImage: "arrow.left.arrow.right",
                    message: "Add a folder under changes/ with an entry.md and before and after pictures, and the change appears here.")
            case .loaded(let list):
                let changes = list.changes.filter { matches(query, [$0.title, $0.id, $0.parts.joined(separator: " ")]) }
                let files = list.onDisk.filter { matches(query, [$0.file, $0.name, $0.name.flatMap { titles[$0] }]) }
                content(ChangesList(changes: changes, onDisk: files))
                    .overlay {
                        if changes.isEmpty && files.isEmpty { ContentUnavailableView.search(text: query) }
                    }
                    .indexSearch($query, prompt: "Search changes")
            }
        }
        .task { await reload(clearing: false) }
        .onProjectChanged(tab) { await reload(clearing: false) }
    }

    private func content(_ list: ChangesList) -> some View {
        let recorded = newestFirst(list.changes)
        var views: [String: ViewSpec] = [:]
        for model in list.onDisk { views["disk:" + model.file] = model.shownView }
        for change in recorded { views[change.id] = change.shownView }
        return List(selection: clickToOpen(views)) {
            if !list.onDisk.isEmpty {
                Section("Just now") {
                    ForEach(list.onDisk) { model in
                        OnDiskRow(model: model, title: model.name.flatMap { titles[$0] }, requests: requests)
                            .tag("disk:" + model.file)
                            .onMiddleClick { tab.openTab(model.shownView) }
                    }
                }
            }
            if list.onDisk.isEmpty {
                rows(recorded)
            } else {
                Section("Recorded") { rows(recorded) }
            }
        }
        .listStyle(.inset)
        .contextMenu(forSelectionType: String.self) { ids in
            if let view = ids.first.flatMap({ views[$0] }) { LinkMenu(tab: tab, view: view) }
        } primaryAction: { ids in
            for view in ids.compactMap({ views[$0] }) { open(view, in: tab, ClickIntent.current) }
        }
    }

    private func rows(_ recorded: [ChangesList.Change]) -> some View {
        ForEach(recorded) { change in
            ChangeRow(change: change)
                .tag(change.id)
                .onMiddleClick { tab.openTab(change.shownView) }
        }
    }

    private func clickToOpen(_ views: [String: ViewSpec]) -> Binding<String?> {
        Binding(
            get: { selected },
            set: { id in
                selected = id
                guard let id, let view = views[id], let event = NSApp.currentEvent,
                    event.type == .leftMouseDown || event.type == .leftMouseUp, event.clickCount == 1
                else { return }
                open(view, in: tab, ClickIntent.current)
            })
    }

    private func reload(clearing: Bool) async {
        if clearing { list = .loading }
        do {
            let reply: ChangesList = try await requests.current.call("changes.list", ["project": requests.project])
            list = .loaded(reply)
            if !reply.onDisk.isEmpty { titles = await catalogItems(requests).mapValues(\.title) }
        } catch is CancellationError {
        } catch {
            if list.value == nil { list = .failed(EngineError(error)) }
        }
    }
}

/// A recorded change: its first before and after, its title, when, and the parts it touched.
private struct ChangeRow: View {
    let change: ChangesList.Change

    var body: some View {
        let pair = picturePairs(of: change).first
        HStack(spacing: Spacing.m) {
            HStack(spacing: Spacing.xxs) {
                Picture(path: pair?.before, label: "Before")
                Picture(path: pair?.after, label: "After")
            }
            .frame(width: 2 * 96 + Spacing.xxs, height: 72)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(change.title)
                    .lineLimit(2)
                HStack(spacing: Spacing.s) {
                    if let date = changeDate(change.date) {
                        Text(date, format: .dateTime.month(.abbreviated).day().year().hour().minute())
                    } else if let date = change.date {
                        Text(date)
                    }
                    if !change.parts.isEmpty {
                        Text(change.parts.joined(separator: ", "))
                            .font(.system(.callout, design: .monospaced))
                            .lineLimit(1)
                    }
                }
                .font(.callout)
                .foregroundStyle(.secondary)
            }
            Spacer(minLength: 0)
        }
        .padding(.vertical, Spacing.xxs)
        .openingRow(
            change.title,
            value: [changeDate(change.date)?.formatted(.dateTime.month(.abbreviated).day().year().hour().minute()) ?? change.date, change.parts.isEmpty ? nil : change.parts.joined(separator: ", ")]
                .compactMap { $0 }.joined(separator: ", "),
            hint: "Shows this change")
    }
}

/// A model that changed on disk since the app last looked: before and after when the engine
/// kept the version before, which the row then opens compared.
private struct OnDiskRow: View {
    let model: ChangesList.ModelOnDisk
    let title: String?
    let requests: PageRequests

    var body: some View {
        HStack(spacing: Spacing.m) {
            Group {
                if model.previous == true {
                    VersionPictures(requests: requests, name: model.name ?? model.file)
                } else {
                    Image(systemName: "cube")
                        .font(.title2.weight(.light))
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .background(.fill.quaternary, in: .rect(cornerRadius: Radius.smallThumbnail))
                        .accessibilityHidden(true)
                }
            }
            .frame(width: 2 * 96 + Spacing.xxs, height: 72)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(title ?? model.name ?? (model.file as NSString).lastPathComponent)
                HStack(spacing: Spacing.s) {
                    Text("Just now")
                    Text(model.file)
                        .font(.system(.callout, design: .monospaced))
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                .font(.callout)
                .foregroundStyle(.secondary)
            }
            Spacer(minLength: 0)
        }
        .padding(.vertical, Spacing.xxs)
        .openingRow(
            title ?? model.name ?? (model.file as NSString).lastPathComponent, value: "Just now, \(model.file)",
            hint: model.previous == true ? "Compares the model with the version before" : "Shows the model in 3D")
    }
}

/// A change's picture, read lazily and scaled down to the size it is shown at.
struct Picture: View {
    let path: String?
    let label: String

    var body: some View {
        CachedImage(path: path) {
            Color.clear
        }
        .aspectRatio(thumbnailAspectRatio, contentMode: .fit)
        .background(.fill.quaternary)
        .clipShape(.rect(cornerRadius: Radius.smallThumbnail))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(label)
        .accessibilityAddTraits(.isImage)
    }
}
