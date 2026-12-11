import Design
import Engine
import SwiftUI

/// The inspector: what is known about whatever the tab shows (a part, a fit, a check, a guide, a
/// change), in sections that appear only when they have something.
public struct DetailsView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        Inspector(tab: tab).id(tab.id)
    }
}

/// What a view is, for the inspector: its kind and name, and the earlier version it shows or
/// compares with, whatever its camera or other options.
private struct Shown: Hashable {
    let view: String
    let name: String?
    let versions: [String: JSONValue]

    init(_ view: ViewSpec) {
        self.view = view.view
        name = view.name
        versions = view.options.filter { ["compare", "was"].contains($0.key) }
    }

    var spec: ViewSpec { ViewSpec(view: view, name: name, options: versions) }
}

private struct Inspector: View {
    let tab: TabModel
    @Environment(\.requests) private var environmentRequests
    @State private var details: Loadable<ShownDetails> = .loading
    @State private var loadedFor: Shown?

    private var requests: Requests { environmentRequests ?? .engine(tab.engine) }

    var body: some View {
        let shown = Shown(tab.current)
        Group {
            switch details {
            case .loading:
                ProgressView { Text("Reading the details") }
                    .controlSize(.small)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            case .failed(let error) where error.code == "not_found":
                EmptyState("Nothing to describe", systemImage: "questionmark.square.dashed", message: error.message)
            case .failed(let error):
                FailureState("Couldn't read the details", error: error) {
                    Task { await load(shown, keepShown: false) }
                }
            case .loaded(let details):
                DetailsContent(tab: tab, details: details, sections: shownSections(details.sections, pick: pickText(stage: tab.pick, view: tab.current)))
            }
        }
        .task(id: shown) { await load(shown, keepShown: shown == loadedFor) }
        .task(id: tab.id) {
            for await event in tab.engine.events() where event.name == "project.changed" || event.name == "checks.changed" {
                guard let notice = try? event.decode(ProjectNotice.self), notice.project == tab.project.project else { continue }
                await load(Shown(tab.current), keepShown: true)
            }
        }
    }

    /// Reads what is known about `shown`; with `keepShown`, what is on screen stays until it comes.
    private func load(_ shown: Shown, keepShown: Bool) async {
        if !keepShown { details = .loading }
        do {
            let reply = try await read(shown)
            guard Shown(tab.current) == shown else { return }
            details = .loaded(reply)
            loadedFor = shown
        } catch is CancellationError {
        } catch {
            guard Shown(tab.current) == shown else { return }
            if !keepShown || details.value == nil { details = .failed(EngineError(error)) }
        }
    }

    private func read(_ shown: Shown) async throws -> ShownDetails {
        let project = JSONValue.string(tab.project.project)
        do {
            let reply: ViewDetails = try await requests.call(viewDetailsOp, ["project": project, "view": .object(shown.spec.object)])
            let sections = reply.sections.isEmpty && shown.name == nil ? projectSections(tab.project) : reply.sections
            return ShownDetails(
                title: reply.title ?? reply.item?.title ?? fallbackTitle(shown), subtitle: reply.subtitle ?? reply.item?.subtitle,
                picture: reply.item, sections: sections)
        } catch let error as EngineError where error.code == "unsupported" || error.code == "bad_request" || partViews.contains(shown.view) {
            return try await readWithoutViewDetails(shown)
        }
    }

    /// What the engine's older requests say about a view, for an engine that cannot describe
    /// any view by itself.
    private func readWithoutViewDetails(_ shown: Shown) async throws -> ShownDetails {
        let project = JSONValue.string(tab.project.project)
        let title = fallbackTitle(shown)
        switch shown.view {
        case "3d", "print":
            guard let name = shown.name else { break }
            let reply: PartDetails = try await requests.call("part.details", ["project": project, "name": .string(name)])
            return ShownDetails(title: reply.item.title, subtitle: reply.item.subtitle, picture: reply.item, sections: reply.sections)
        case "check", "fit":
            guard let name = shown.name else { break }
            let list: ChecksList = try await requests.call("checks.list", ["project": project])
            let check = list.checks.first { shown.view == "check" ? $0.id == name : ($0.view == shown.spec || $0.evidenceView == shown.spec) }
            if let check { return ShownDetails(title: check.title, subtitle: name, picture: nil, sections: checkSections(check)) }
            if shown.view == "fit", let part = try? await requests.call("part.details", ["project": project, "name": .string(name)], as: PartDetails.self) {
                return ShownDetails(title: part.item.title, subtitle: part.item.subtitle, picture: part.item, sections: part.sections)
            }
        case "guide":
            guard let name = shown.name else { break }
            let list: GuidesList = try await requests.call("guides.list", ["project": project])
            if let guide = list.guides.first(where: { $0.name == name }) {
                return ShownDetails(title: guide.title, subtitle: guide.name, picture: nil, sections: guideSections(guide))
            }
        case "change":
            guard let name = shown.name else { break }
            let list: ChangesList = try await requests.call("changes.list", ["project": project])
            if let change = list.changes.first(where: { $0.id == name }) {
                return ShownDetails(title: change.title, subtitle: change.id, picture: nil, sections: changeSections(change))
            }
        default:
            break
        }
        let sections = shown.name == nil ? projectSections(tab.project) : []
        return ShownDetails(title: title, subtitle: shown.name == title ? nil : shown.name ?? tab.project.name, picture: nil, sections: sections)
    }

    private func fallbackTitle(_ shown: Shown) -> String {
        if let name = shown.name { return name }
        switch shown.view {
        case "check": return "Checks"
        case "change": return "Changes"
        case "guide": return "Guides"
        case "cost": return "Cost"
        case "build": return "Build"
        default: return tab.project.name
        }
    }
}

/// The request that describes any view, as `part.details` describes a part.
let viewDetailsOp = "view.details"

private struct ProjectNotice: Decodable, Sendable {
    let project: String?
}

private struct DetailsContent: View {
    let tab: TabModel
    let details: ShownDetails
    let sections: [DetailSection]
    @Environment(\.requests) private var environmentRequests
    @State private var drawnThumb: String?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.l) {
                VStack(alignment: .leading, spacing: Spacing.xs) {
                    if let item = details.picture {
                        ThumbnailTile(path: item.thumb ?? drawnThumb, label: item.title)
                            .padding(.bottom, Spacing.s)
                            .task(id: item.name) { await drawThumb(item) }
                    }
                    Text(details.title)
                        .titleRole()
                        .accessibilityAddTraits(.isHeader)
                    if let subtitle = details.subtitle, subtitle != details.title {
                        Text(subtitle)
                            .idRole(beside: .title3)
                            .textSelection(.enabled)
                    }
                }
                ForEach(sections) { section in
                    Divider()
                    DetailSectionView(tab: tab, section: section)
                }
            }
            .padding(Spacing.l)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

extension DetailsContent {
    /// Asks the engine to draw the part's picture when the details came without one.
    private func drawThumb(_ item: Item) async {
        drawnThumb = nil
        guard item.thumb == nil else { return }
        let requests = environmentRequests ?? .engine(tab.engine)
        let reply = try? await requests.call(
            "thumb", ["project": .string(tab.project.project), "name": .string(item.name), "px": .number(640)],
            as: Thumb.self)
        drawnThumb = reply?.path
    }
}

private struct DetailSectionView: View {
    let tab: TabModel
    let section: DetailSection

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            Text(section.title)
                .font(.headline)
                .accessibilityAddTraits(.isHeader)
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: Spacing.s, verticalSpacing: Spacing.s) {
                ForEach(Array(section.rows.enumerated()), id: \.offset) { _, row in
                    switch row {
                    case .value(let label, let value):
                        KeyValueRow(label, value: value)
                    case .links(let label, let links, let more):
                        KeyValueRow(label) {
                            VStack(alignment: .leading, spacing: Spacing.xs) {
                                ForEach(Array(links.enumerated()), id: \.offset) { _, link in
                                    LinkButton(tab: tab, link: link)
                                }
                                if let more {
                                    Text(more).foregroundStyle(.secondary)
                                }
                            }
                        }
                    case .copy(let label, let text):
                        KeyValueRow(label) {
                            VStack(alignment: .leading, spacing: Spacing.xs) {
                                Text(text)
                                    .font(.callout.monospaced())
                                    .fixedSize(horizontal: false, vertical: true)
                                CopyButton("Copy \(label)", text: text)
                                    .buttonStyle(.borderless)
                                    .controlSize(.small)
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A link to another view: a click shows it in this tab, ⌘-click and middle-click open a new tab.
private struct LinkButton: View {
    let tab: TabModel
    let link: PartDetails.Link

    var body: some View {
        Button(link.title) {
            switch ClickIntent.current {
            case .show: tab.show(link.view)
            case .openTab: tab.openTab(link.view)
            }
        }
        .buttonStyle(.link)
        .multilineTextAlignment(.leading)
        .onMiddleClick { tab.openTab(link.view) }
        .contextMenu {
            Button("Open in New Tab") { tab.openTab(link.view) }
            Button("Copy Link") { tab.copyLink(link.view) }
        }
        .accessibilityAction(named: "Open in New Tab") { tab.openTab(link.view) }
    }
}
