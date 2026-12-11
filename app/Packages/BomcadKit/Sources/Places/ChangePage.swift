import Design
import Engine
import SwiftUI

/// How a before and after pair is compared.
enum CompareMode: String, CaseIterable, Identifiable {
    case wipe
    case sideBySide
    case flip

    var id: String { rawValue }

    var title: String {
        switch self {
        case .wipe: "Wipe"
        case .sideBySide: "Side by Side"
        case .flip: "Flip"
        }
    }
}

/// One change: what it says, and each before and after pair from the same camera.
struct ChangePage: View {
    let tab: TabModel
    let id: String
    @Environment(\.requests) private var injected
    @State private var change: Loadable<ChangesList.Change> = .loading
    @State private var items: [String: Item] = [:]
    @State private var pairIndex = 0
    @State private var showingAfter = false
    @AppStorage("changeCompareMode") private var mode: CompareMode = .wipe
    @FocusState private var focused: Bool
    @State private var viewportHeight: CGFloat = 800

    private var requests: PageRequests { PageRequests(injected: injected, tab: tab) }

    var body: some View {
        Group {
            switch change {
            case .loading:
                Waiting("Reading the change")
            case .failed(let error) where error.code == "not_found":
                EmptyState(
                    "No change named “\(id)”", systemImage: "arrow.left.arrow.right",
                    message: "The project has no folder changes/\(id) with an entry.md; the Changes page lists the ones it has.")
            case .failed(let error):
                FailureState("Couldn't read the change", error: error) { Task { await reload(clearing: true) } }
            case .loaded(let change):
                content(change)
            }
        }
        .task { await reload(clearing: false) }
        .onProjectChanged(tab) { await reload(clearing: false) }
    }

    private var comparePicker: some View {
        Picker("Compare", selection: $mode) {
            ForEach(CompareMode.allCases) { Text($0.title).tag($0) }
        }
        .labelsHidden()
    }

    private func content(_ change: ChangesList.Change) -> some View {
        let pairs = picturePairs(of: change)
        let index = min(pairIndex, max(pairs.count - 1, 0))
        return ScrollView {
            VStack(alignment: .leading, spacing: Spacing.l) {
                ChangeHeader(tab: tab, change: change, items: items)
                if !pairs.isEmpty {
                    VStack(alignment: .leading, spacing: Spacing.m) {
                        HStack(spacing: Spacing.m) {
                            ViewThatFits(in: .horizontal) {
                                comparePicker.pickerStyle(.segmented).fixedSize()
                                comparePicker.pickerStyle(.menu).frame(maxWidth: 160)
                            }
                            Spacer()
                            if pairs.count > 1 {
                                Text("\(index + 1) of \(pairs.count)")
                                    .fixedSize()
                                    .numberRole()
                                    .foregroundStyle(.secondary)
                                ControlGroup {
                                    Button("Previous", systemImage: "chevron.backward") { move(-1, count: pairs.count) }
                                        .disabled(index == 0)
                                    Button("Next", systemImage: "chevron.forward") { move(1, count: pairs.count) }
                                        .disabled(index == pairs.count - 1)
                                }
                                .fixedSize()
                            }
                        }
                        Comparison(pair: pairs[index], mode: mode, maxHeight: max(viewportHeight - 160, 240), showingAfter: $showingAfter)
                        if let caption = pairs[index].caption {
                            Text(caption)
                                .foregroundStyle(.secondary)
                                .textSelection(.enabled)
                        }
                        if pairs.count > 1 {
                            PairStrip(pairs: pairs, selected: index) { pairIndex = $0 }
                        }
                    }
                    .focusable()
                    .focused($focused)
                    .focusEffectDisabled()
                    .onKeyPress(.leftArrow) {
                        move(-1, count: pairs.count)
                        return .handled
                    }
                    .onKeyPress(.rightArrow) {
                        move(1, count: pairs.count)
                        return .handled
                    }
                    .onKeyPress(.space) {
                        guard mode == .flip else { return .ignored }
                        showingAfter.toggle()
                        return .handled
                    }
                }
                if let body = change.body, !body.isEmpty {
                    ProseView(blocks: prose(body))
                        .frame(maxWidth: 680, alignment: .leading)
                }
            }
            .padding(Spacing.xl)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { viewportHeight = $0 }
        .onAppear { focused = true }
    }

    private func move(_ step: Int, count: Int) {
        let next = min(max(pairIndex + step, 0), count - 1)
        guard next != pairIndex else { return }
        pairIndex = next
        showingAfter = false
    }

    private func reload(clearing: Bool) async {
        if clearing { change = .loading }
        do {
            let reply: ChangesList.Change = try await requests.current.call(
                "change.get", ["project": requests.project, "id": .string(id)])
            change = .loaded(reply)
            if !reply.parts.isEmpty { items = await catalogItems(requests) }
        } catch is CancellationError {
        } catch {
            if change.value == nil { change = .failed(EngineError(error)) }
        }
    }
}

/// The title, when, the commit, the lede and the parts a change touched.
private struct ChangeHeader: View {
    let tab: TabModel
    let change: ChangesList.Change
    let items: [String: Item]

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            Text(change.title)
                .font(.title.weight(.semibold))
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: Spacing.m) {
                if let date = changeDate(change.date) {
                    Text(date, format: .dateTime.weekday(.wide).month(.wide).day().year().hour().minute())
                } else if let date = change.date {
                    Text(date)
                }
                if let commit = change.commit {
                    Text(commit.prefix(7))
                        .font(.system(.body, design: .monospaced))
                        .textSelection(.enabled)
                        .help(commit)
                        .contextMenu { CopyButton("Copy Commit", text: commit) }
                }
            }
            .foregroundStyle(.secondary)
            if let lede = lede(of: change) {
                Text(lede)
                    .font(.title3)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !change.parts.isEmpty {
                Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: Spacing.m, verticalSpacing: Spacing.xs) {
                    ForEach(change.parts, id: \.self) { part in
                        GridRow {
                            let view = items[part]?.defaultView ?? ViewSpec(view: "3d", name: part)
                            Text(items[part]?.title ?? part)
                            Text(part).idRole()
                            Button(view.view == "parts" ? "Show Part" : openTitle(for: view)) { open(view, in: tab, ClickIntent.current) }
                                .contextMenu { LinkMenu(tab: tab, view: view) }
                        }
                    }
                }
                .padding(.top, Spacing.xs)
            }
        }
    }
}

/// Small pictures of every pair, to choose one.
private struct PairStrip: View {
    let pairs: [PicturePair]
    let selected: Int
    let choose: (Int) -> Void

    var body: some View {
        ScrollView(.horizontal) {
            LazyHStack(spacing: Spacing.s) {
                ForEach(Array(pairs.enumerated()), id: \.element.id) { index, pair in
                    Button {
                        choose(index)
                    } label: {
                        Picture(path: pair.after ?? pair.before, label: pair.caption ?? "Pair \(index + 1)")
                            .frame(width: 96)
                            .overlay {
                                if index == selected {
                                    RoundedRectangle(cornerRadius: Radius.smallThumbnail)
                                        .strokeBorder(Palette.marine, lineWidth: 2)
                                }
                            }
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(index == selected ? .isSelected : [])
                    .help(pair.caption ?? pair.key)
                }
            }
            .padding(.vertical, Spacing.xxs)
        }
        .scrollIndicators(.never)
        .frame(height: 80)
    }
}
