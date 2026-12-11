import Design
import Engine
import SwiftUI

/// The inspector: what is known about the part the tab shows, in sections that appear only when
/// they have something.
public struct DetailsView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        PartInspector(tab: tab).id(tab.id)
    }
}

private struct PartInspector: View {
    let tab: TabModel
    @Environment(\.requests) private var environmentRequests
    @State private var details: Loadable<PartDetails> = .loading
    @State private var shownName: String?

    private var requests: Requests { environmentRequests ?? .engine(tab.engine) }

    var body: some View {
        Group {
            if let name = partName(for: tab.current) {
                switch details {
                case .loading:
                    ProgressView { Text("Reading the details") }
                        .controlSize(.small)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                case .failed(let error):
                    FailureState("Couldn't read the details", error: error) {
                        Task { await load(name, keepShown: false) }
                    }
                case .loaded(let details):
                    DetailsContent(tab: tab, details: details, sections: shownSections(details, view: tab.current))
                }
            } else {
                EmptyState("No part shown", systemImage: "info.circle", message: "Details appear here for a part.")
            }
        }
        .task(id: partName(for: tab.current)) {
            guard let name = partName(for: tab.current) else { return }
            await load(name, keepShown: name == shownName)
        }
        .task(id: tab.id) {
            for await event in tab.engine.events() where event.name == "project.changed" {
                guard let notice = try? event.decode(ProjectNotice.self), notice.project == tab.project.project,
                    let name = partName(for: tab.current)
                else { continue }
                await load(name, keepShown: true)
            }
        }
    }

    /// Reads the details of `name`; with `keepShown`, what is on screen stays until they come.
    private func load(_ name: String, keepShown: Bool) async {
        if !keepShown { details = .loading }
        do {
            let reply: PartDetails = try await requests.call(
                "part.details", ["project": .string(tab.project.project), "name": .string(name)])
            guard partName(for: tab.current) == name else { return }
            details = .loaded(reply)
            shownName = name
        } catch is CancellationError {
        } catch {
            guard partName(for: tab.current) == name else { return }
            if !keepShown || details.value == nil { details = .failed(EngineError(error)) }
        }
    }
}

private struct ProjectNotice: Decodable, Sendable {
    let project: String?
}

private struct DetailsContent: View {
    let tab: TabModel
    let details: PartDetails
    let sections: [DetailSection]
    @Environment(\.requests) private var environmentRequests
    @State private var drawnThumb: String?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.l) {
                VStack(alignment: .leading, spacing: Spacing.xs) {
                    ThumbnailTile(path: details.item.thumb ?? drawnThumb, label: details.item.title)
                        .padding(.bottom, Spacing.s)
                        .task(id: details.item.name) { await drawThumb() }
                    Text(details.item.title)
                        .titleRole()
                        .textSelection(.enabled)
                        .accessibilityAddTraits(.isHeader)
                    if let subtitle = details.item.subtitle {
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
    private func drawThumb() async {
        drawnThumb = nil
        guard details.item.thumb == nil else { return }
        let requests = environmentRequests ?? .engine(tab.engine)
        let reply = try? await requests.call(
            "thumb", ["project": .string(tab.project.project), "name": .string(details.item.name), "px": .number(640)],
            as: ThumbReply.self)
        drawnThumb = reply?.path
    }
}

private struct ThumbReply: Decodable, Sendable {
    let path: String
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
                    case .links(let label, let links):
                        KeyValueRow(label) {
                            VStack(alignment: .leading, spacing: Spacing.xs) {
                                ForEach(Array(links.enumerated()), id: \.offset) { _, link in
                                    LinkButton(tab: tab, link: link)
                                }
                            }
                        }
                    case .copy(let label, let text):
                        KeyValueRow(label) {
                            VStack(alignment: .leading, spacing: Spacing.xs) {
                                Text(text)
                                    .font(.callout.monospaced())
                                    .textSelection(.enabled)
                                    .lineLimit(6)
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
