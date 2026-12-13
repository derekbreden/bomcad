import Agents
import Design
import Engine
import Remote
import SwiftUI

/// The destinations and browser below a project folder.
public struct SidebarView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        CatalogSidebar(tab: tab).id(tab.id)
    }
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
            VStack(spacing: 1) {
                let destinations = model.places.filter { $0 != .cost }
                let active = Place.holding(tab.current, among: destinations)
                ForEach(destinations) { place in
                    let view = model.destination(for: place)
                    SidebarDestination(
                        title: place.title, systemImage: place.systemImage, selected: place == active,
                        count: model.count(for: place)
                    ) {
                        model.open(view, ClickIntent.current)
                    }
                    .onMiddleClick { model.open(view, .openTab) }
                    .contextMenu { Button("Open in New Tab") { model.open(view, .openTab) } }
                }
            }
            .padding(.horizontal, 10)
            .padding(.bottom, 10)
            Divider().padding(.horizontal, 16)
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
                    Spacer(minLength: 0)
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
                AgentBriefButton(tab: tab, model: model)
                AgentsStatusButton(engine: tab.engine)
                RemoteStatusButton(engine: tab.engine)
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
        .onChange(of: model.place) { model.query = "" }
        .onChange(of: tab.current) { _, current in
            if current.view != "parts" || current.name != nil { tab.catalogSection = nil }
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
