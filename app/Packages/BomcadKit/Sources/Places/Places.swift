import Design
import Engine
import SwiftUI

/// The pages for a tab whose view is a check, a change, a guide, cost, build or the catalog.
public struct PlaceView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        let view = tab.current
        Group {
            switch (view.view, view.name) {
            case ("check", nil): ChecksPage(tab: tab)
            case ("check", let id?): CheckPage(tab: tab, id: id)
            case ("change", nil): ChangesPage(tab: tab)
            case ("change", let id?): ChangePage(tab: tab, id: id)
            case ("guide", nil): GuidesPage(tab: tab)
            case ("guide", let name?): GuidePage(tab: tab, name: name)
            case ("parts", _): CatalogPage(tab: tab)
            case ("cost", _):
                EmptyState("Nothing for Cost", systemImage: "dollarsign.circle", message: "This project has nothing for Cost.")
            case ("build", _):
                EmptyState("Nothing for Build", systemImage: "hammer", message: "This project has nothing for Build.")
            default:
                EmptyState("Nothing to show", systemImage: "questionmark.square.dashed", message: "This tab's view, “\(view.view)”, is not one this app shows.")
            }
        }
        .id(PageKey(view: view.view, name: view.name, tab: tab.id))
    }
}

/// Which page is shown: a new key starts the page afresh.
private struct PageKey: Hashable {
    let view: String
    let name: String?
    let tab: UUID
}

extension View {
    /// Runs `reload` whenever the engine says this tab's project changed on disk.
    func onProjectChanged(_ tab: TabModel, perform reload: @escaping @MainActor () async -> Void) -> some View {
        task(id: tab.id) {
            for await event in tab.engine.events() where event.name == "project.changed" {
                guard let notice = try? event.decode(ProjectNotice.self), notice.project == tab.project.project else { continue }
                await reload()
            }
        }
    }
}

extension View {
    /// Runs `reload` whenever the engine says it measured this tab's project's checks again.
    func onChecksChanged(_ tab: TabModel, perform reload: @escaping @MainActor () async -> Void) -> some View {
        task(id: "checks:" + tab.id.uuidString) {
            for await event in tab.engine.events() where event.name == "checks.changed" {
                guard let notice = try? event.decode(ProjectNotice.self), notice.project == tab.project.project else { continue }
                await reload()
            }
        }
    }
}

/// The `project.changed` and `checks.changed` events, as far as the pages read them.
struct ProjectNotice: Decodable, Sendable {
    let project: String?
}

/// Waiting for something, said in words.
struct Waiting: View {
    let what: String

    init(_ what: String) {
        self.what = what
    }

    var body: some View {
        ProgressView(what)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// The requests a page sends: the host's, or the tab's engine.
@MainActor
struct PageRequests {
    let injected: Requests?
    let tab: TabModel

    var current: Requests { injected ?? .engine(tab.engine) }
    var project: JSONValue { .string(tab.project.project) }
}

/// Shows `view` here, or in a new tab for ⌘-click, double-click and middle-click.
@MainActor
func open(_ view: ViewSpec, in tab: TabModel, _ intent: ClickIntent = ClickIntent.current) {
    switch intent {
    case .show: tab.show(view)
    case .openTab: tab.openTab(view)
    }
}

/// Open in New Tab and Copy Link, for a menu.
struct LinkMenu: View {
    let tab: TabModel
    let view: ViewSpec

    var body: some View {
        Button("Open") { tab.show(view) }
        Button("Open in New Tab") { tab.openTab(view) }
        Button("Copy Link") { tab.copyLink(view) }
    }
}

/// Part links in changes and guides can point at prints or catalog-only items.
@MainActor
func catalogItems(_ requests: PageRequests) async -> [String: Item] {
    guard let list: PartsList = try? await requests.current.call("parts.list", ["project": requests.project]) else { return [:] }
    return Dictionary(list.sections.flatMap(\.items).map { ($0.name, $0) }, uniquingKeysWith: { first, _ in first })
}

extension View {
    func indexSearch(_ query: Binding<String>, prompt: String) -> some View {
        safeAreaInset(edge: .top, spacing: 0) {
            SearchField(text: query, prompt: prompt)
                .frame(maxWidth: 280)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, Spacing.l)
                .padding(.top, Spacing.l)
        }
    }
}
