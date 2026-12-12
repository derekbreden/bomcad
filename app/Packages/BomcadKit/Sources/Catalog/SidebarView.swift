import Agents
import Design
import Engine
import SwiftUI

/// Project switcher, navigation, and the browser for the selected section.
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
        VStack(alignment: .leading, spacing: 0) {
            ProjectHeader(project: tab.project)
                .padding(.horizontal, 14)
                .padding(.top, 6)
                .padding(.bottom, 12)

            if !model.places.isEmpty {
                VStack(spacing: 1) {
                    let active = Place.holding(tab.current, among: model.places)
                    ForEach(model.places.filter { $0 == .parts || $0 == .build }) { place in
                        DestinationRow(place: place, count: model.count(for: place), selected: place == active) { intent in
                            let current = tab.current
                            if place == .build, Place.parts.views.contains(current.view),
                               let item = model.parts.value?.lazy.flatMap(\.items).first(where: { $0.name == current.name }),
                               item.marks?.assembly == true {
                                model.open(ViewSpec(view: "build", name: item.name), intent)
                            } else {
                                model.open(place.overview, intent)
                            }
                        }
                    }
                }
                .padding(.horizontal, 10)
                .padding(.bottom, 10)
                Divider().padding(.horizontal, 16)
            }
            let browsingCatalog = tab.current.view == "parts" && tab.current.name == nil
            if !browsingCatalog, !model.places.isEmpty, model.place != .cost, model.place != .build {
                HStack(spacing: 10) {
                    SearchField(text: $model.query, prompt: "Search \(model.place.title.lowercased())")
                    if model.place == .parts {
                        LayoutButton()
                    }
                }
                .padding(.horizontal, 14)
                .padding(.top, 12)
                .padding(.bottom, 6)
            }
            Group {
                if model.places.isEmpty {
                    EmptyState("Nothing to show", systemImage: "folder", message: "No models, checks, changes or guides were found in this folder.")
                } else {
                    switch model.place {
                    case .parts where browsingCatalog: CatalogSections(tab: tab, model: model)
                    case .parts: PartsPlace(model: model)
                    case .checks: ChecksPlace(model: model)
                    case .changes: ChangesPlace(model: model)
                    case .guides: GuidesPlace(model: model)
                    case .cost, .build: SummaryPlace(model: model, place: model.place)
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            Divider().padding(.horizontal, 16)
            VStack(spacing: 11) {
                let tools = model.places.filter { $0 != .parts && $0 != .build && $0 != .cost }
                if !tools.isEmpty {
                    let active = Place.holding(tab.current, among: tools)
                    Menu {
                        ForEach(tools) { tool in
                            let label = tool.title + (model.count(for: tool).map { "  (\($0.formatted()))" } ?? "")
                            Button(label, systemImage: tool.systemImage) { model.open(tool.overview, .show) }
                        }
                    } label: {
                        HStack {
                            Image(systemName: active?.systemImage ?? "tray.full").frame(width: 18)
                                .accessibilityHidden(true)
                            Text(active?.title ?? "Project review")
                            Spacer()
                            Image(systemName: "chevron.up.chevron.down").font(.caption)
                                .accessibilityHidden(true)
                        }
                        .foregroundStyle(active == nil ? Color.secondary : Palette.marine)
                        .contentShape(.rect)
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
                    .help("Checks, changes and guides")
                    .accessibilityLabel("Project review")
                    .accessibilityValue(active?.title ?? "")
                }
                AgentBriefButton(tab: tab, model: model)
                AgentsStatusButton(engine: tab.engine)
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 12)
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
            if current.view != "parts" || current.name != nil { tab.catalogSection = nil }
            if let place = Place.browser(for: current, among: model.places), place != model.place {
                model.query = ""
                model.place = place
            }
        }
    }
}

private struct CatalogSections: View {
    let tab: TabModel
    let model: CatalogModel

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 1) {
                Text("Show in catalog")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 10)
                    .padding(.bottom, 6)
                filter(nil)
                if let sections = model.parts.value {
                    ForEach(sections) { section in
                        filter(section.title)
                    }
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 14)
        }
    }

    private func filter(_ section: String?) -> some View {
        let selected = section == tab.catalogSection
        return Button {
            tab.catalogSection = section
        } label: {
            HStack {
                Text(section ?? "All parts")
                Spacer()
                if selected { Image(systemName: "checkmark").foregroundStyle(Palette.marine) }
            }
            .padding(.horizontal, 10)
            .frame(height: 28)
            .background(selected ? Color.primary.opacity(0.06) : .clear, in: .rect(cornerRadius: 7))
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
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
            HStack(spacing: 11) {
                Image(systemName: "folder.fill")
                    .font(.system(size: 24, weight: .medium))
                    .foregroundStyle(Palette.marine.gradient)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(project.name)
                        .font(.system(size: 15, weight: .semibold))
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Text(actions.saveSampleCopy != nil ? "Sample project" : "Project folder")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, 4)
            .padding(.vertical, 3)
            .contentShape(.rect)
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .accessibilityLabel("Project")
        .accessibilityValue(project.name)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityHint("Open a folder, switch projects, or reveal this folder")
        .help(project.root)
    }
}

private struct DestinationRow: View {
    let place: Place
    let count: Int?
    let selected: Bool
    let open: (ClickIntent) -> Void
    @State private var hovering = false

    var body: some View {
        Button {
            open(ClickIntent.current)
        } label: {
            HStack(spacing: 10) {
                Image(systemName: place.systemImage)
                    .font(.system(size: 15, weight: .medium))
                    .frame(width: 18)
                    .foregroundStyle(selected ? Palette.marine : Color.secondary)
                    .accessibilityHidden(true)
                Text(place.title)
                    .font(.body.weight(.medium))
                Spacer()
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
        .onMiddleClick { open(.openTab) }
        .accessibilityLabel(place.title)
        .accessibilityValue(count.map { $0.formatted() } ?? "")
        .accessibilityAddTraits(selected ? [.isSelected] : [])
        .accessibilityRemoveTraits(selected ? [] : [.isSelected])
        .contextMenu { Button("Open in New Tab") { open(.openTab) } }
    }
}

private struct LayoutButton: View {
    @AppStorage(PartsLayout.storageKey) private var layout: PartsLayout = .list

    var body: some View {
        let next = layout == .list ? PartsLayout.grid : .list
        let title = next == .grid ? "Show parts as grid" : "Show parts as list"
        Button(title, systemImage: next == .grid ? "square.grid.2x2" : "list.bullet") {
            layout = next
        }
        .labelStyle(.iconOnly)
        .font(.system(size: 15))
        .buttonStyle(.plain)
        .foregroundStyle(.secondary)
        .frame(width: 22, height: 24)
        .help(title)
    }
}
