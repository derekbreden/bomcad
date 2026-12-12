import AppKit
import Design
import Engine
import SwiftUI

/// What a new tab shows: the project's name, what it holds, the problems it reported on opening,
/// and every part as a large tile, with search.
struct CatalogPage: View {
    let tab: TabModel
    @Environment(\.requests) private var injected
    @State private var sections: Loadable<[PartsList.Section]> = .loading
    @State private var query = ""
    @State private var engineMatches: Set<String> = []
    @State private var thumbs: Thumbs?

    private var requests: PageRequests { PageRequests(injected: injected, tab: tab) }
    private var empty: Bool { sections.value?.allSatisfy(\.items.isEmpty) ?? (tab.project.counts?.parts == 0) }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.xl) {
                if !empty { header }
                if !tab.project.problems.isEmpty {
                    ProblemsList(tab: tab)
                }
                parts
            }
            .padding(Spacing.xl)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .defaultScrollAnchor(empty ? .center : .top, for: .alignment)
        .task {
            if thumbs == nil { thumbs = Thumbs(requests: requests) }
            await reload(clearing: false)
        }
        .task(id: tab.id) {
            for await event in tab.engine.events() where event.name == "thumb.ready" {
                guard let notice = try? event.decode(ThumbNotice.self), notice.project == tab.project.project else { continue }
                thumbs?.ready(notice.name, path: notice.path)
            }
        }
        .onProjectChanged(tab) {
            thumbs?.forgetAsked()
            await reload(clearing: false)
        }
        .task(id: query) { await searchEngine() }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            Text(tab.catalogSection ?? tab.project.name)
                .font(.largeTitle.weight(.semibold))
                .textSelection(.enabled)
            if tab.catalogSection == nil, let counts = tab.project.counts, counts.parts > 0 {
                Text(holdings(counts))
                    .font(.title3)
                    .numberRole()
                    .foregroundStyle(.secondary)
            }
            SearchField(text: $query, prompt: "Search parts")
                .frame(maxWidth: 320)
                .padding(.top, Spacing.s)
        }
    }

    @ViewBuilder private var parts: some View {
        switch sections {
        case .loading:
            ProgressView("Reading the parts")
                .frame(maxWidth: .infinity)
                .padding(.top, Spacing.xl)
        case .failed(let error):
            FailureState("Couldn't list the parts", error: error) { Task { await reload(clearing: true) } }
        case .loaded(let all):
            let shown = filtered(all)
            if empty {
                ContentUnavailableView {
                    Label("No models in “\(tab.project.name)”", systemImage: "folder")
                } description: {
                    Text("Add a STEP, STL, 3MF, OBJ, glTF or GLB file to this folder or a subfolder. It will appear here automatically.")
                } actions: {
                    Button("Show in Finder") {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: tab.project.root)])
                    }
                    Button("Open Another Folder…") {
                        NSApp.sendAction(Selector(("openFolder:")), to: nil, from: nil)
                    }
                }
            } else if shown.isEmpty {
                ContentUnavailableView.search(text: query)
            } else {
                LazyVStack(alignment: .leading, spacing: Spacing.xl) {
                    ForEach(shown) { section in
                        VStack(alignment: .leading, spacing: Spacing.m) {
                            Text(section.title)
                                .font(.headline)
                                .accessibilityAddTraits(.isHeader)
                            LazyVGrid(
                                columns: [GridItem(.adaptive(minimum: 180, maximum: 260), spacing: Spacing.l, alignment: .top)],
                                alignment: .leading, spacing: Spacing.l
                            ) {
                                ForEach(section.items) { item in
                                    PartTile(tab: tab, item: item, thumbs: thumbs)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func filtered(_ all: [PartsList.Section]) -> [PartSection] {
        let group = tab.catalogSection.flatMap { name in all.contains { $0.title == name } ? name : nil }
        return all.compactMap { section in
            guard group == nil || section.title == group else { return nil }
            let items = section.items.filter { engineMatches.contains($0.name) || matches(query, [$0.title, $0.name, $0.subtitle]) }
            return items.isEmpty ? nil : PartSection(title: section.title, items: items)
        }
    }

    private func reload(clearing: Bool) async {
        if clearing { sections = .loading }
        do {
            let list: PartsList = try await requests.current.call("parts.list", ["project": requests.project])
            sections = .loaded(list.sections)
            if empty { query = "" }
            if let group = tab.catalogSection, !list.sections.contains(where: { $0.title == group }) {
                tab.catalogSection = nil
            }
            thumbs?.redrawChanged(list.sections.flatMap(\.items))
        } catch is CancellationError {
        } catch {
            if sections.value == nil { sections = .failed(EngineError(error)) }
        }
    }

    /// Asks the engine which parts match, after a pause in typing: it also matches aliases,
    /// maker numbers and model files.
    private func searchEngine() async {
        let text = query.trimmingCharacters(in: .whitespaces)
        guard !text.isEmpty else {
            engineMatches = []
            return
        }
        try? await Task.sleep(for: .milliseconds(200))
        guard !Task.isCancelled else { return }
        let list = try? await requests.current.call("parts.list", ["project": requests.project, "query": .string(text)], as: PartsList.self)
        guard !Task.isCancelled else { return }
        engineMatches = Set(list?.sections.flatMap { $0.items.map(\.name) } ?? [])
    }
}

/// A section of the catalog as the search leaves it.
struct PartSection: Identifiable {
    let title: String
    let items: [Item]
    var id: String { title }
}

/// A part: its picture, its name and its id; a click shows it in this tab.
private struct PartTile: View {
    let tab: TabModel
    let item: Item
    let thumbs: Thumbs?

    private var view: ViewSpec { item.defaultView }

    var body: some View {
        Button {
            open(view, in: tab, ClickIntent.current)
        } label: {
            VStack(alignment: .leading, spacing: Spacing.xs) {
                PartImage(item: item, path: thumbs?.path(for: item), version: thumbs?.version(for: item) ?? 0)
                    .accessibilityHidden(!item.views.isEmpty)
                    .overlay(alignment: .topTrailing) {
                        HStack(spacing: Spacing.xs) {
                            if item.marks?.failing == true {
                                Circle().fill(Palette.fail).frame(width: 8, height: 8)
                                    .accessibilityLabel("Has a failing check")
                            }
                            if item.marks?.print == true {
                                Image(systemName: "printer.fill")
                                    .font(.caption)
                                    .foregroundStyle(Palette.stageInk)
                                    .accessibilityLabel("Has a print")
                            }
                        }
                        .padding(Spacing.s)
                    }
                Text(item.title)
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)
                if let subtitle = item.subtitle {
                    Text(subtitle)
                        .idRole()
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .onMiddleClick { tab.openTab(view) }
        .contextMenu { LinkMenu(tab: tab, view: view) }
        .onAppear { thumbs?.want(item) }
        .onDisappear { thumbs?.unwant(item) }
        .accessibilityElement(children: .combine)
        .accessibilityHint("Shows this part")
    }
}

/// The problems a project reported on opening, in one line: how many, a disclosure with each
/// file and message (and Reveal in Finder), and a question for the agent to fix them.
struct ProblemsList: View {
    let tab: TabModel
    @State private var expanded = false
    @State private var brief: AgentBrief?

    private var problems: [ProjectInfo.Problem] { tab.project.problems }

    var body: some View {
        DisclosureGroup(isExpanded: $expanded) {
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: Spacing.m, verticalSpacing: Spacing.s) {
                ForEach(Array(problems.enumerated()), id: \.offset) { _, problem in
                    GridRow {
                        Text(problemPlace(problem))
                            .font(.system(.body, design: .monospaced))
                            .numberRole()
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .help(problem.file)
                        Text(problem.message)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Button("Reveal in Finder") { reveal(problem.file) }
                            .controlSize(.small)
                    }
                }
            }
            .padding(.top, Spacing.s)
        } label: {
            HStack(spacing: Spacing.m) {
                Label(problems.count == 1 ? "1 problem opening the project" : "\(problems.count) problems opening the project", systemImage: "exclamationmark.triangle.fill")
                    .font(.headline)
                    .symbolRenderingMode(.multicolor)
                    .accessibilityAddTraits(.isHeader)
                Spacer(minLength: Spacing.m)
                Button(problems.count == 1 ? "Ask your agent to fix it…" : "Ask your agent to fix them…") {
                    brief = AgentBrief(project: tab.project, view: ViewSpec(view: "parts"), title: nil, pick: nil, note: nil, problems: problems)
                }
                .controlSize(.small)
                .help("Prepare a question with these problems to paste into your agent")
                .popover(isPresented: Binding(get: { brief != nil }, set: { if !$0 { brief = nil } }), arrowEdge: .bottom) {
                    if let brief { AgentComposer(brief: brief, engine: tab.engine) }
                }
            }
        }
    }

    private func reveal(_ file: String) {
        let root = tab.project.root
        let url = file.hasPrefix("/") ? URL(fileURLWithPath: file) : URL(fileURLWithPath: root).appending(path: file)
        NSWorkspace.shared.activateFileViewerSelecting([url])
    }
}

/// Where a problem is, for its line in the disclosure: the file's name and the line.
func problemPlace(_ problem: ProjectInfo.Problem) -> String {
    let name = (problem.file as NSString).lastPathComponent
    return problem.line.map { "\(name), line \($0)" } ?? name
}

/// The `thumb.ready` event.
private struct ThumbNotice: Decodable, Sendable {
    let project: String?
    let name: String
    let path: String
}

/// Thumbnails asked for as tiles come on screen, a few at a time.
@MainActor
@Observable
final class Thumbs {
    @ObservationIgnored private let requests: PageRequests
    private var drawn: [String: String] = [:]
    private var versions: [String: Int] = [:]
    @ObservationIgnored private var wanted: [String] = []
    @ObservationIgnored private var asked: Set<String> = []
    /// The items whose tiles are on screen now.
    @ObservationIgnored private var visible: Set<String> = []
    @ObservationIgnored private var inFlight = 0
    @ObservationIgnored private var unavailable = false
    private static let atOnce = 3
    private static let pixels = 480

    init(requests: PageRequests) {
        self.requests = requests
    }

    func path(for item: Item) -> String? { drawn[item.name] ?? item.thumb }
    func version(for item: Item) -> Int { versions[item.name] ?? 0 }

    func want(_ item: Item) {
        visible.insert(item.name)
        guard !item.views.isEmpty, path(for: item) == nil else { return }
        ask(item.name)
    }

    func unwant(_ item: Item) {
        visible.remove(item.name)
        wanted.removeAll { $0 == item.name }
    }

    /// After the list is read again: the tiles on screen whose model changed (the engine has no
    /// picture of it as it is now) are drawn again, the picture of the file as it was shown
    /// until the new one comes. A tile that stays on screen is never told it appeared again.
    func redrawChanged(_ items: [Item]) {
        for item in items where item.thumb == nil && visible.contains(item.name) && !item.views.isEmpty {
            ask(item.name)
        }
    }

    private func ask(_ name: String) {
        guard !unavailable, !asked.contains(name) else { return }
        wanted.removeAll { $0 == name }
        wanted.append(name)
        pump()
    }

    func ready(_ name: String, path: String) {
        ImageCache.shared.forget(path)
        drawn[name] = path
        versions[name, default: 0] += 1
    }

    func forgetAsked() {
        asked.removeAll()
    }

    private func pump() {
        while inFlight < Self.atOnce, let name = wanted.popLast() {
            asked.insert(name)
            inFlight += 1
            Task {
                defer {
                    inFlight -= 1
                    pump()
                }
                do {
                    let reply: Thumb = try await requests.current.call(
                        "thumb", ["project": requests.project, "name": .string(name), "px": .number(Double(Self.pixels))])
                    drawn[name] = reply.path
                } catch let error as EngineError where error.code == "unsupported" {
                    unavailable = true
                    wanted.removeAll()
                } catch {}
            }
        }
    }
}
