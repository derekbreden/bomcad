import Design
import Engine
import PartFit
import PartPrint
import SwiftUI

extension EnvironmentValues {
    @Entry public var requestPartRevision: (@MainActor @Sendable (String) -> Void)? = nil
}

/// The inspector: what is known about whatever the tab shows (a part, a fit, a check, a guide, a
/// change), in sections that appear only when they have something.
public struct DetailsView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        Inspector(tab: tab, record: false).id(tab.id)
    }
}

/// Only options that change the inspected object require another service request.
private struct Shown: Hashable {
    let view: String
    let name: String?
    let options: [String: JSONValue]

    init(_ view: ViewSpec) {
        self.view = view.view
        name = view.name
        options = view.options.filter { ["compare", "was", "moving", "fixed", "plate", "component", "solid", "file"].contains($0.key) }
    }

    var spec: ViewSpec { ViewSpec(view: view, name: name, options: options) }
}

/// The body of a catalog record, also available for parts with no model or print.
public struct CatalogRecord: View {
    private let tab: TabModel

    public init(tab: TabModel) { self.tab = tab }

    public var body: some View {
        Inspector(tab: tab, record: true).id(tab.id)
    }
}

private struct Inspector: View {
    let tab: TabModel
    let record: Bool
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
                DetailsContent(tab: tab, details: details, record: record)
                    .id(shown)
            }
        }
        .task(id: shown) { await load(shown, keepShown: shown == loadedFor) }
        .onChange(of: tab.project) {
            guard !record, shown.view == "parts" || shown.name == nil else { return }
            Task { await load(shown, keepShown: true) }
        }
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
        if let file = shown.options["file"]?.string {
            let rows: [PartDetails.Row] = [
                PartDetails.Row(label: "Source", value: "3D Variant CPQ"),
                PartDetails.Row(label: "Scene file", value: (file as NSString).lastPathComponent, code: true),
            ]
            return ShownDetails(
                title: shown.name ?? (file as NSString).lastPathComponent,
                subtitle: "Configured 3D Scene",
                picture: nil,
                sections: [PartDetails.Section(title: "Configured Variant", rows: rows)]
            )
        }
        if !record && (shown.view == "parts" || shown.view == "erp" || shown.name == nil && shown.view != "check") {
            return ShownDetails(title: tab.project.name, subtitle: nil, picture: nil, sections: projectSections(tab.project))
        }
        let project = JSONValue.string(tab.project.project)
        do {
            let reply: ViewDetails = try await requests.call(viewDetailsOp, ["project": project, "view": .object(shown.spec.object)])
            let sections = shown.name == nil ? reply.sections + projectSections(tab.project) : reply.sections
            return ShownDetails(
                title: reply.title ?? reply.item?.title ?? fallbackTitle(shown), subtitle: reply.subtitle ?? reply.item?.subtitle,
                picture: reply.item, sections: sections, components: reply.components ?? [])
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
            guard let name = shown.spec.options["component"]?.string ?? shown.name else { break }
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
        case "cost", "build": return "Materials"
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
    let record: Bool
    @Environment(\.requestPartRevision) private var requestPartRevision
    @Environment(FitWorkspace.self) private var fit: FitWorkspace?

    var body: some View {
        let pick = pickText(stage: tab.pick, view: tab.current)
        let sections = shownSections(details.sections, pick: pick)
        let hasReport = tab.current.view == "fit" && fit?.hasReport(for: tab) == true
        let content = inspectorSections(sections, item: details.picture, components: details.components)
            .compactMap { fitSection($0, view: tab.current, hasReport: hasReport) }
        ScrollView {
            VStack(alignment: .leading, spacing: record ? 22 : 15) {
                if details.picture != nil || content.isEmpty { heading }
                if let item = details.picture,
                   record || tab.current.view == "3d" || tab.current.view == "print" || tab.current.view == "fit"
                {
                    let showOpen = record && !item.views.isEmpty
                    let showRevisions = item.kind != "file" && requestPartRevision != nil
                    if showOpen || showRevisions {
                        HStack {
                            if showOpen {
                                Button("Open \(item.views.first == "print" ? "Print" : "Model")") { tab.show(item.defaultView) }
                            }
                            if item.kind != "file", let requestPartRevision {
                                Button("Revision Requests…", systemImage: "text.bubble") {
                                    requestPartRevision(item.name)
                                }
                                .accessibilityIdentifier("engineering.revisions")
                            }
                        }
                    }
                }
                if hasReport {
                    if details.picture != nil { Divider() }
                    FitReportView(tab: tab)
                }
                ForEach(content) { section in
                    if hasReport || details.picture != nil || section.id != content.first?.id { Divider() }
                    DetailSectionView(tab: tab, section: section)
                }
            }
            .padding(record ? 30 : 18)
            .frame(maxWidth: record ? 560 : .infinity, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .scrollBounceBehavior(.basedOnSize)
    }

    @ViewBuilder private var heading: some View {
        if let item = details.picture {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 7) {
                    Image(systemName: item.kindSymbol)
                        .font(.system(size: record ? 20 : 16, weight: .medium))
                        .foregroundStyle(Palette.marine)
                        .accessibilityHidden(true)
                    Text(item.kindLabel)
                        .font(.system(size: 14, weight: .semibold))
                        .accessibilityAddTraits(.isHeader)
                    Spacer(minLength: 0)
                    if item.name != item.title && item.kind != "file" {
                        Text(item.name)
                            .font(.system(.callout, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .lineLimit(2)
                            .truncationMode(.middle)
                            .help(item.name)
                    }
                }
                if record || tab.current.view == "print" && tab.current.name != item.name {
                    Text(item.title)
                        .font(record ? .largeTitle.weight(.semibold) : .headline)
                        .textSelection(.enabled)
                }
                if let description = details.sections.first(where: { $0.title == "Identity" })?.rows.first(where: { $0.label == "Description" })?.value,
                   description != item.title {
                    Text(description)
                        .font(record ? .title3 : .callout)
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        } else {
            Text(details.title)
                .titleRole()
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityAddTraits(.isHeader)
        }
    }
}

private struct DetailSectionView: View {
    let tab: TabModel
    let section: DetailSection

    @State private var expanded = false

    private func factTitle(_ label: String) -> String {
        switch label {
        case "Meant": "Target"
        case "Travel free": "Free travel"
        case "Kind" where section.title == "Fit": "Type"
        default: label
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            Text(section.title)
                .font(.headline)
                .accessibilityAddTraits(.isHeader)
            ForEach(Array(section.rows.enumerated()), id: \.offset) { _, row in
                switch row {
                case .file(let label, let path, let guide):
                    ProjectFileButton(tab: tab, title: label, path: path, guide: guide, source: section.title == "Files")
                case .value(let label, let value):
                    if section.title == "Fit", label == "Against", section.rows.count == 1 {
                        Text("Pick two solids in the model or choose by name.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    } else {
                        Fact(label: factTitle(label), value: value, code: false)
                    }
                case .code(let label, let value):
                    Fact(label: label, value: value, code: true)
                case .explained(let label, let value, let evidence):
                    Fact(label: factTitle(label), value: value, code: false)
                        .help(evidence)
                case .staleSlice(let evidence):
                    StaleSliceNotice(tab: tab, evidence: evidence)
                case .links(let label, let links, let more):
                    VStack(alignment: .leading, spacing: 2) {
                        if label != section.title && label != "Open" {
                            Text(label).font(.callout).foregroundStyle(.secondary)
                        }
                        ForEach(Array(links.prefix(expanded ? links.count : 6).enumerated()), id: \.offset) { _, link in
                            LinkButton(tab: tab, link: link, component: label == "Contains")
                        }
                        if links.count > 6 {
                            Button(expanded ? "Show fewer" : "Show all \(links.count)") { expanded.toggle() }
                                .buttonStyle(MarineLink())
                                .font(.callout)
                                .padding(.top, 4)
                        }
                        if let more { Text(more).foregroundStyle(.secondary) }
                    }
                case .copy(let label, let text):
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        if label == "Pick" {
                            Text(SelectionSummary(text).title)
                                .font(.callout)
                                .textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                        } else {
                            Text(label).foregroundStyle(.secondary)
                        }
                        Spacer(minLength: 0)
                        CopyButton("Copy \(label)", text: text)
                            .buttonStyle(.borderless)
                            .controlSize(.small)
                            .fixedSize()
                            .help(label == "Pick" ? "Copy the exact geometry and location for your agent" : "Copy \(label)")
                    }
                    if label != "Pick" {
                        Text(text)
                            .font(.callout.monospaced())
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct Fact: View {
    let label: String
    let value: String
    let code: Bool

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                Text(label).foregroundStyle(.secondary).fixedSize()
                Spacer(minLength: 0)
                fact.fixedSize()
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(label).foregroundStyle(.secondary)
                fact.fixedSize(horizontal: false, vertical: true)
            }
        }
        .font(.callout)
    }

    private var fact: some View {
        Text(value)
            .font(code ? .callout.monospaced() : .callout.monospacedDigit())
            .textSelection(.enabled)
    }
}

private struct LinkButton: View {
    let tab: TabModel
    let link: PartDetails.Link
    let component: Bool
    @State private var hovering = false

    var body: some View {
        let parts = component ? componentLabel(link.title) : (title: link.title, quantity: nil)
        Button {
            switch ClickIntent.current {
            case .show: tab.show(link.view)
            case .openTab: tab.openTab(link.view)
            }
        } label: {
            HStack(spacing: 8) {
                Image(systemName: icon)
                    .font(.system(size: 13))
                    .frame(width: 16)
                    .foregroundStyle(Palette.marine)
                Text(parts.title)
                    .font(.callout)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
                if let quantity = parts.quantity {
                    Text("×\(quantity)")
                        .font(.callout.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
                Image(systemName: "chevron.right")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(.tertiary)
            }
            .padding(.vertical, 5)
            .contentShape(.rect)
            .background {
                if hovering {
                    RoundedRectangle(cornerRadius: 6)
                        .fill(Palette.marine.opacity(0.09))
                        .padding(.horizontal, -5)
                }
            }
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .onMiddleClick { tab.openTab(link.view) }
        .contextMenu {
            Button("Open in New Tab") { tab.openTab(link.view) }
            Button("Copy Link") { tab.copyLink(link.view) }
        }
        .accessibilityLabel(link.title)
        .accessibilityAction(named: "Open in New Tab") { tab.openTab(link.view) }
    }

    private var icon: String {
        switch link.view.view {
        case "3d" where link.view.options["only"] != nil: "cube.transparent"
        case "guide": "doc.text"
        case "fit": "arrow.left.and.right"
        case "print": "printer"
        case "check": "checkmark.circle"
        case "parts": "shippingbox"
        default: "cube"
        }
    }
}
