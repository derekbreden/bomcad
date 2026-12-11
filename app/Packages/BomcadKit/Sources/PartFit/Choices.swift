import Design
import Engine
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

/// A part with no declared fit, shown by itself: asks which solid to check it against.
struct FitChooser: View {
    let tab: TabModel
    let part: String

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            Text("Check \(part) against…")
                .font(.headline)
            Text("No fit is declared for \(part). Choose a solid to see how the two meet, the nearest first.")
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            SolidList(tab: tab, part: part) {}
                .frame(height: 320)
                .clipShape(.rect(cornerRadius: Radius.selection))
        }
        .padding(Spacing.m)
        .frame(width: 340)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.selection + Spacing.xs))
    }
}
