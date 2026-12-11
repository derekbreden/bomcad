import Agents
import Design
import Engine
import SwiftUI

/// The sidebar: the project header, the places row, search, the list of the place chosen, and
/// the agent connection at the foot.
public struct SidebarView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        CatalogSidebar(tab: tab).id(tab.id)
    }
}

/// What the project header's menu can do besides Reveal in Finder. The window sets it.
public struct ProjectMenuActions {
    /// Open Folder…
    public var openFolder: (() -> Void)?
    /// Recent project folders, newest first.
    public var recent: [URL]
    public var openRecent: (URL) -> Void
    /// Save a Copy of the Sample…, offered only in the sample's own window.
    public var saveSampleCopy: (() -> Void)?

    public init(
        openFolder: (() -> Void)? = nil, recent: [URL] = [], openRecent: @escaping (URL) -> Void = { _ in },
        saveSampleCopy: (() -> Void)? = nil
    ) {
        self.openFolder = openFolder
        self.recent = recent
        self.openRecent = openRecent
        self.saveSampleCopy = saveSampleCopy
    }
}

extension EnvironmentValues {
    @Entry public var projectMenuActions = ProjectMenuActions()
}

private struct CatalogSidebar: View {
    let tab: TabModel
    @State private var model: CatalogModel
    @Environment(\.requests) private var requests

    init(tab: TabModel) {
        self.tab = tab
        _model = State(initialValue: CatalogModel(tab: tab, requests: .engine(tab.engine)))
    }

    var body: some View {
        @Bindable var model = model
        VStack(alignment: .leading, spacing: Spacing.s) {
            ProjectHeader(project: tab.project)
                .padding(.horizontal, Spacing.m)
            if model.places.count > 1 {
                PlacesPicker(places: model.places, selection: $model.place)
                    .padding(.horizontal, Spacing.m)
            }
            if !model.places.isEmpty {
                SearchField(text: $model.query, prompt: "Search \(model.place.title.lowercased())")
                    .padding(.horizontal, Spacing.m)
            }
            Group {
                if model.places.isEmpty {
                    EmptyState("Nothing to show", systemImage: "folder", message: "No models, checks, changes or guides were found in this folder.")
                } else {
                    switch model.place {
                    case .parts: PartsPlace(model: model)
                    case .checks: ChecksPlace(model: model)
                    case .changes: ChangesPlace(model: model)
                    case .guides: GuidesPlace(model: model)
                    case .cost, .build: SummaryPlace(model: model, place: model.place)
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            AgentsStatusButton(engine: tab.engine)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, Spacing.m)
                .padding(.bottom, Spacing.s)
        }
        .task {
            model.requests = requests ?? .engine(tab.engine)
            await model.follow()
        }
        .task(id: model.place) {
            model.requests = requests ?? .engine(tab.engine)
            await model.loadPlace()
        }
        .task(id: model.searchQuery) { await model.searchEngine() }
        .onChange(of: tab.current) { _, current in
            if let place = Place.holding(current, among: model.places), place != model.place {
                model.place = place
            }
        }
    }
}

private struct ProjectHeader: View {
    let project: ProjectInfo
    @Environment(\.projectMenuActions) private var actions

    var body: some View {
        Menu {
            if let openFolder = actions.openFolder {
                Button("Open Folder…", action: openFolder)
            }
            if let saveSampleCopy = actions.saveSampleCopy {
                Button("Save a Copy of the Sample…", action: saveSampleCopy)
            }
            if !actions.recent.isEmpty {
                Section("Recent Projects") {
                    ForEach(actions.recent, id: \.self) { url in
                        Button(FileManager.default.displayName(atPath: url.path)) { actions.openRecent(url) }
                    }
                }
            }
            Divider()
            Button("Reveal in Finder") {
                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: project.root)])
            }
        } label: {
            HStack(spacing: Spacing.xs) {
                Text(project.name)
                    .font(.headline)
                    .lineLimit(1)
                Image(systemName: "chevron.down")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
            }
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
        .help(project.root)
    }
}

private struct PlacesPicker: View {
    let places: [Place]
    @Binding var selection: Place

    var body: some View {
        Picker("Place", selection: $selection) {
            ForEach(places) { place in
                Label(place.title, systemImage: place.systemImage)
                    .labelStyle(.iconOnly)
                    .help(place.title)
                    .tag(place)
            }
        }
        .pickerStyle(.segmented)
        .labelsHidden()
        .frame(maxWidth: .infinity)
    }
}
