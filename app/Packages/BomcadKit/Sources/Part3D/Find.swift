import Design
import Engine
import Stage
import SwiftUI

/// The solids whose names hold every word of `query`, in their order; all of them for an empty
/// query.
func matches(_ names: [String], query: String) -> [String] {
    let words = query.lowercased().split(separator: " ").map(String.init)
    guard !words.isEmpty else { return names }
    return names.filter { name in
        let lower = name.lowercased()
        return words.allSatisfy { lower.contains($0) }
    }
}

/// ⌘F over the stage: a field that lists the model's solids as you type. Return frames and
/// selects the chosen one; Escape closes.
struct FindPanel: View {
    let model: StageModel
    let close: () -> Void
    @State private var query = ""
    @State private var names: [String] = []
    @State private var chosen = 0
    @FocusState private var focused: Bool

    private var found: [String] { Array(matches(names, query: query).prefix(200)) }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            TextField("Find a solid", text: $query)
                .textFieldStyle(.plain)
                .font(.title3)
                .focused($focused)
                .padding(.horizontal, Spacing.m)
                .padding(.vertical, Spacing.s)
                .onSubmit { pick(at: chosen) }
                .onKeyPress(.downArrow) { move(1) }
                .onKeyPress(.upArrow) { move(-1) }
                .onKeyPress(.escape) {
                    close()
                    return .handled
                }
                .onChange(of: query) { chosen = 0 }
                .accessibilityLabel("Find a solid")
            if !found.isEmpty {
                Divider()
                ScrollViewReader { scroller in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(Array(found.enumerated()), id: \.element) { index, name in
                                Text(name)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .padding(.horizontal, Spacing.m)
                                    .padding(.vertical, Spacing.xs)
                                    .background(index == chosen ? AnyShapeStyle(.selection) : AnyShapeStyle(.clear), in: .rect(cornerRadius: Spacing.xs))
                                    .contentShape(.rect)
                                    .onTapGesture { pick(at: index) }
                                    .accessibilityAddTraits(index == chosen ? [.isButton, .isSelected] : .isButton)
                            }
                        }
                        .padding(Spacing.xs)
                    }
                    .frame(height: min(CGFloat(found.count) * 26 + Spacing.s, 240))
                    .onChange(of: chosen) {
                        if found.indices.contains(chosen) { scroller.scrollTo(found[chosen]) }
                    }
                }
            } else if !query.isEmpty, !names.isEmpty {
                Divider()
                Text("No solid is named “\(query)”")
                    .foregroundStyle(.secondary)
                    .padding(Spacing.m)
            }
        }
        .frame(width: 360)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.selection + Spacing.xs))
        .task {
            focused = true
            if let reply = try? await model.command(["do": "solids"]),
                case .array(let solids)? = { if case .object(let o) = reply { o["solids"] } else { nil } }()
            {
                names = solids.compactMap { if case .object(let o) = $0 { o["name"]?.string } else { nil } }
            }
        }
    }

    private func move(_ by: Int) -> KeyPress.Result {
        guard !found.isEmpty else { return .ignored }
        chosen = min(max(chosen + by, 0), found.count - 1)
        return .handled
    }

    private func pick(at index: Int) {
        let found = self.found
        guard found.indices.contains(index) else { return }
        let name = found[index]
        Task {
            await model.select(StagePick(solid: name, pick: "solid: \(name)", label: name, mode: PickMode.part.rawValue))
            _ = try? await model.command(["do": "frame", "solids": name])
        }
        close()
    }
}
