import AppKit
import Design
import Engine
import SwiftUI

/// The shelf of guides: each one's cover, title and page count, on the shelves the engine gives.
struct GuidesPage: View {
    let tab: TabModel
    @Environment(\.requests) private var injected
    @State private var query = ""
    @State private var guides: Loadable<[GuidesList.Guide]> = .loading

    private var requests: PageRequests { PageRequests(injected: injected, tab: tab) }

    var body: some View {
        Group {
            switch guides {
            case .loading:
                Waiting("Reading the guides")
            case .failed(let error):
                FailureState("Couldn't read the guides", error: error) { Task { await reload(clearing: true) } }
            case .loaded(let list) where list.isEmpty:
                EmptyState(
                    "No guides", systemImage: "book.closed",
                    message: "Add PDFs under a folder named in [guides] include in bomcad.toml, or name one in a part's documents, and they appear here.")
            case .loaded(let list):
                let shown = list.filter { matches(query, [$0.title, $0.name, $0.section, $0.summary]) }
                shelf(shown)
                    .overlay {
                        if shown.isEmpty { ContentUnavailableView.search(text: query) }
                    }
                    .indexSearch($query, prompt: "Search guides")
            }
        }
        .task { await reload(clearing: false) }
        .onProjectChanged(tab) { await reload(clearing: false) }
    }

    private func shelf(_ list: [GuidesList.Guide]) -> some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: Spacing.xl) {
                ForEach(shelves(list, projectName: tab.project.name), id: \.title) { shelf in
                    VStack(alignment: .leading, spacing: Spacing.m) {
                        Text(shelf.title)
                            .font(.headline)
                            .accessibilityAddTraits(.isHeader)
                        LazyVGrid(
                            columns: [GridItem(.adaptive(minimum: 160, maximum: 220), spacing: Spacing.l, alignment: .top)],
                            alignment: .leading, spacing: Spacing.l
                        ) {
                            ForEach(shelf.guides) { guide in
                                GuideTile(tab: tab, guide: guide)
                            }
                        }
                    }
                }
            }
            .padding(Spacing.xl)
        }
    }

    private func reload(clearing: Bool) async {
        if clearing { guides = .loading }
        do {
            let reply: GuidesList = try await requests.current.call("guides.list", ["project": requests.project])
            guides = .loaded(reply.guides)
        } catch is CancellationError {
        } catch {
            if guides.value == nil { guides = .failed(EngineError(error)) }
        }
    }
}

private struct GuideTile: View {
    let tab: TabModel
    let guide: GuidesList.Guide

    var body: some View {
        Button {
            open(guide.shownView, in: tab, ClickIntent.current)
        } label: {
            VStack(alignment: .leading, spacing: Spacing.xs) {
                Cover(guide: guide)
                Text(guide.title)
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)
                if let pages = guide.pages {
                    Text(pages == 1 ? "1 page" : "\(pages) pages")
                        .font(.callout)
                        .numberRole()
                        .foregroundStyle(.secondary)
                }
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .onMiddleClick { tab.openTab(guide.shownView) }
        .contextMenu {
            LinkMenu(tab: tab, view: guide.shownView)
            Divider()
            Button("Reveal in Finder") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: guide.path)]) }
        }
        .help(guide.summary ?? guide.name)
        .accessibilityLabel([guide.title, guide.pages.map { $0 == 1 ? "1 page" : "\($0) pages" }].compactMap { $0 }.joined(separator: ", "))
        .accessibilityHint("Shows this guide")
    }
}
