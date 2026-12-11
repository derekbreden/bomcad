import Design
import Engine
import Stage
import SwiftUI

/// What a fit view can move to: `fit.choices`.
struct FitChoices: Decodable, Sendable {
    /// The solids the part stands for.
    var side: [String]
    /// The model's other solids, in name order.
    var solids: [String]
    /// Those within reach of the part, nearest first.
    var neighbours: [Neighbour]
    /// The declared fits that name the same part.
    var fits: [Named]

    struct Neighbour: Decodable, Hashable, Sendable {
        var name: String
        var mm: Double
    }

    struct Named: Decodable, Hashable, Sendable {
        var id: String
        var name: String
    }

    static func load(_ tab: TabModel, name: String, neighbours: Bool) async -> Loadable<FitChoices> {
        do {
            return .loaded(
                try await tab.engine.call(
                    "fit.choices", ["project": tab.project.project, "name": name, "neighbours": neighbours]))
        } catch {
            return .failed(EngineError(error))
        }
    }
}

/// The part side `a` stands for in a link: the `A` of `A+B`, or a fit's one part or glob.
func movingSide(of name: String?, report: [String]) -> String? {
    if let name, let plus = name.firstIndex(of: "+") { return String(name[..<plus]) }
    return report.isEmpty ? nil : report.joined(separator: ",")
}

/// Chooses another solid to check side `a` against, nearest first.
struct OtherSideButton: View {
    let tab: TabModel
    let side: [String]
    @State private var choosing = false

    var body: some View {
        Button("Check Against…") { choosing = true }
            .disabled(movingSide(of: tab.current.name, report: side) == nil)
            .help("Check this part against any other solid")
            .popover(isPresented: $choosing, arrowEdge: .bottom) {
                if let part = movingSide(of: tab.current.name, report: side) {
                    SolidList(tab: tab, part: part) { choosing = false }
                        .frame(width: 320, height: 420)
                }
            }
    }
}

/// The other declared fits of the same part, when it has more than this one.
struct OtherFitsMenu: View {
    let tab: TabModel
    @State private var fits: [FitChoices.Named] = []

    var body: some View {
        HStack {
            if fits.count > 1 {
                Menu("Other Fits") {
                    ForEach(fits, id: \.self) { fit in
                        Button(fit.name) { tab.show(ViewSpec(view: "fit", name: fit.id)) }
                            .disabled(fit.id == tab.current.name)
                    }
                }
                .fixedSize()
            }
        }
        .task(id: tab.current.name) {
            guard let name = tab.current.name else { return }
            fits = await FitChoices.load(tab, name: name, neighbours: false).value?.fits ?? []
        }
    }
}

/// A searchable list of the model's solids, the part's neighbours first; choosing one shows the
/// part's fit against it.
struct SolidList: View {
    let tab: TabModel
    let part: String
    let chosen: () -> Void
    @State private var choices: Loadable<FitChoices> = .loading
    @State private var query = ""

    var body: some View {
        VStack(spacing: 0) {
            SearchField(text: $query, prompt: "Search solids")
                .padding(Spacing.s)
            Divider()
            switch choices {
            case .loading:
                ProgressView("Finding what is near \(part)")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            case .failed(let error):
                FailureState("Couldn't list the solids", error: error)
            case .loaded(let choices):
                list(choices)
            }
        }
        .task(id: part) { choices = await FitChoices.load(tab, name: part, neighbours: true) }
    }

    private func matches(_ name: String) -> Bool {
        query.isEmpty || name.localizedCaseInsensitiveContains(query)
    }

    private func list(_ choices: FitChoices) -> some View {
        let near = choices.neighbours.filter { matches($0.name) }
        let nearNames = Set(choices.neighbours.map(\.name))
        let rest = choices.solids.filter { matches($0) && !nearNames.contains($0) }
        return List {
            if !near.isEmpty {
                Section("Nearby") {
                    ForEach(near, id: \.self) { neighbour in
                        row(neighbour.name, detail: neighbour.mm <= 0 ? "Touching" : "\(FitWords.mm(neighbour.mm)) mm away")
                    }
                }
            }
            if !rest.isEmpty {
                Section(near.isEmpty ? "Solids" : "Everything else") {
                    ForEach(rest, id: \.self) { row($0, detail: nil) }
                }
            }
        }
        .overlay {
            if near.isEmpty && rest.isEmpty {
                ContentUnavailableView.search(text: query)
            }
        }
    }

    private func row(_ name: String, detail: String?) -> some View {
        Button {
            tab.show(ViewSpec(view: "fit", name: "\(part)+\(name)"))
            chosen()
        } label: {
            HStack {
                Text(name)
                    .font(.system(.body, design: .monospaced))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer()
                if let detail {
                    Text(detail).numberRole().foregroundStyle(.secondary)
                }
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
    }
}

/// Names are from the actual loaded assembly, even when they also name a catalog part.
struct FitPair: Hashable {
    let model: String?
    var moving: String?
    var fixed: String?

    init(_ view: ViewSpec) {
        model = view.name
        moving = view.options["moving"]?.string
        fixed = view.options["fixed"]?.string
    }

    var view: ViewSpec {
        var result = ViewSpec(view: "fit", name: model)
        result.options["moving"] = moving.map(JSONValue.string)
        result.options["fixed"] = fixed.map(JSONValue.string)
        return result
    }

    var replacingFixed: ViewSpec {
        var pair = self
        pair.fixed = nil
        return pair.view
    }

    var swapped: ViewSpec {
        var pair = self
        pair.moving = fixed
        pair.fixed = moving
        return pair.view
    }

    /// Return a view to measure only when the second side has been picked.
    mutating func pick(_ name: String) -> ViewSpec? {
        guard let moving else {
            self.moving = name
            return nil
        }
        guard moving.lowercased() != name.lowercased() else { return nil }
        fixed = name
        return view
    }

    static func names(in result: JSONValue) -> [String] {
        guard case .object(let all) = result, let solids = all["solids"]?.array else { return [] }
        var seen = Set<String>()
        return solids.compactMap { solid in
            guard case .object(let row) = solid, let name = row["name"]?.string, !name.isEmpty,
                !name.contains("*"), !name.contains("?"), seen.insert(name.lowercased()).inserted
            else { return nil }
            return name
        }
    }
}

/// Pick directly on the model, or search by name to reach a solid inside it.
struct FitChooser: View {
    let tab: TabModel
    let stage: StageModel
    let selection: [String]
    @State private var pair: FitPair
    @State private var names: [String]?
    @State private var problem: String?

    init(tab: TabModel, stage: StageModel, selection: [String]) {
        self.tab = tab
        self.stage = stage
        self.selection = selection
        _pair = State(initialValue: FitPair(tab.current))
    }

    var body: some View {
        ZStack {
            if let problem {
                GlassCapsule {
                    HStack {
                        Text(problem).font(.callout)
                        Button("Retry") { Task { await load() } }
                    }
                }
            } else if let names, names.count < 2 {
                AssemblyChoices(tab: tab)
            } else if let names {
                VStack(spacing: Spacing.s) {
                    Text(pair.moving == nil ? "Pick two solids in the model or choose by name" : "Pick the second solid to measure the gap")
                        .font(.callout.weight(.medium))
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                    HStack(spacing: Spacing.s) {
                        FitSolidButton(prompt: "First solid", selected: pair.moving, names: names, swatch: Palette.fitA) { name in
                            pair.moving = name
                            mark(name)
                        }
                        Image(systemName: "arrow.left.and.right").foregroundStyle(.secondary)
                            .accessibilityHidden(true)
                        FitSolidButton(prompt: "Second solid", selected: nil, names: names.filter {
                            $0.lowercased() != pair.moving?.lowercased()
                        }, swatch: Palette.fitB, choose: pick)
                        .disabled(pair.moving == nil)
                        if pair.moving != nil {
                            Button("Clear first solid", systemImage: "xmark.circle.fill") {
                                pair.moving = nil
                                Task { await stage.clearSelection() }
                            }
                            .labelStyle(.iconOnly)
                            .buttonStyle(.plain)
                            .foregroundStyle(.secondary)
                            .help("Choose a new pair")
                        }
                    }
                }
                .padding(Spacing.m)
                .glassEffect(.regular, in: .rect(cornerRadius: 16))
            } else {
                GlassCapsule { ProgressView("Finding solids…").controlSize(.small) }
            }
        }
        .tint(Palette.marine)
        .task(id: stage.isLoading) {
            guard !stage.isLoading else { return }
            await load()
        }
        .onChange(of: stage.selection?.solid) { _, solid in
            guard let solid, let names, names.count > 1, names.contains(solid) else { return }
            pick(solid)
        }
    }

    private func load() async {
        do {
            let list = FitPair.names(in: try await stage.command(["do": "solids"]))
            guard !Task.isCancelled else { return }
            names = list
            problem = nil
            if let moving = pair.moving, !list.contains(moving) { pair.moving = nil }
            if pair.moving == nil, selection.count == 1, let first = selection.first, list.contains(first) {
                pair.moving = first
                mark(first)
            }
        } catch {
            if !Task.isCancelled { problem = EngineError(error).message }
        }
    }

    private func pick(_ name: String) {
        if let measured = pair.pick(name) { tab.show(measured) }
    }

    private func mark(_ name: String) {
        Task {
            await stage.select(StagePick(solid: name, pick: "solid: \(name)", label: name, mode: PickMode.part.rawValue))
        }
    }
}

/// A standalone component may also be catalogued in one or more assemblies.
private struct AssemblyChoices: View {
    let tab: TabModel
    @State private var parents: [PartDetails.Link] = []

    var body: some View {
        VStack(spacing: Spacing.s) {
            Text("Fit needs two solids in the same assembly.")
                .font(.callout.weight(.medium))
                .multilineTextAlignment(.center)
            if parents.count > 1 {
                Menu("Open an assembly") {
                    ForEach(parents, id: \.self) { parent in
                        Button(parent.title) { open(parent) }
                    }
                }
                .fixedSize()
            } else if let parent = parents.first {
                Button("Open \(parent.title)") { open(parent) }.lineLimit(1)
            } else {
                Button("Back to 3D") { tab.switchMode(to: "3d") }
            }
        }
        .padding(Spacing.m)
        .glassEffect(.regular, in: .rect(cornerRadius: 16))
        .task(id: tab.current.name) {
            guard let name = tab.current.name,
                let details = try? await tab.engine.call(
                    "part.details", ["project": tab.project.project, "name": name], as: PartDetails.self)
            else { return }
            let links = details.sections.flatMap(\.rows).first { $0.label == "Used in" }?.links ?? []
            parents = links.filter { $0.view.view == "3d" && $0.view.name != name }
        }
    }

    private func open(_ parent: PartDetails.Link) {
        tab.show(ViewSpec(view: "fit", name: parent.view.name))
    }
}

private struct FitSolidButton: View {
    let prompt: String
    let selected: String?
    let names: [String]
    let swatch: Swatch
    let choose: (String) -> Void

    @State private var showing = false
    @State private var search = ""
    @State private var highlighted: String?

    var body: some View {
        Button {
            search = ""
            highlighted = selected
            showing = true
        } label: {
            HStack(spacing: Spacing.s) {
                Circle().fill(swatch).frame(width: 9, height: 9).accessibilityHidden(true)
                Text(selected ?? prompt).lineLimit(1).truncationMode(.middle)
                Image(systemName: "chevron.down").imageScale(.small).foregroundStyle(.secondary)
            }
            .frame(idealWidth: 115, maxWidth: 155)
        }
        .help(selected ?? "Choose by name")
        .popover(isPresented: $showing, arrowEdge: .top) {
            let filtered = names.filter { search.isEmpty || $0.localizedCaseInsensitiveContains(search) }
            let focused = highlighted.flatMap { filtered.contains($0) ? $0 : nil } ?? filtered.first
            VStack(spacing: 0) {
                SearchField(
                    text: $search, prompt: "Search solids",
                    onMoveDown: { move(1, from: focused, in: filtered) },
                    onMoveUp: { move(-1, from: focused, in: filtered) },
                    onSubmit: { if let focused { accept(focused) } }
                )
                .onChange(of: search) { highlighted = nil }
                .padding(Spacing.s)
                Divider()
                ScrollViewReader { reader in
                    ScrollView {
                        LazyVStack(spacing: 1) {
                            ForEach(filtered, id: \.self) { name in
                                Button { accept(name) } label: {
                                    HStack {
                                        Text(name).lineLimit(2).truncationMode(.middle)
                                        Spacer()
                                        if selected == name { Image(systemName: "checkmark") }
                                    }
                                    .frame(minHeight: 28)
                                    .padding(.horizontal, Spacing.s)
                                    .background(Palette.enamel.opacity(focused == name ? 0.14 : 0), in: .rect(cornerRadius: 6))
                                    .contentShape(.rect)
                                }
                                .buttonStyle(.plain)
                                .accessibilityLabel(name)
                                .help(name)
                                .onHover { if $0 { highlighted = name } }
                            }
                        }
                        .padding(Spacing.xs)
                    }
                    .onChange(of: focused, initial: true) {
                        if let focused { reader.scrollTo(focused) }
                    }
                    .overlay {
                        if filtered.isEmpty { Text("No matching solids").foregroundStyle(.secondary) }
                    }
                }
            }
            .frame(width: 292, height: min(356, 62 + 32 * CGFloat(max(1, names.count))))
        }
    }

    private func move(_ step: Int, from focused: String?, in results: [String]) {
        guard let focused, let index = results.firstIndex(of: focused), results.indices.contains(index + step) else { return }
        highlighted = results[index + step]
    }

    private func accept(_ name: String) {
        showing = false
        choose(name)
    }
}
