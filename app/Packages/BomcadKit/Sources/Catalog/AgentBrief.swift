import Design
import Engine
import SwiftUI

struct AgentBrief: Equatable {
    let project: ProjectInfo
    let view: ViewSpec
    let title: String?
    let pick: String?
    let note: String?

    var suggestion: String {
        switch view.view {
        case "fit": "Do these parts fit? Check the closest surfaces and show me what you measured."
        case "print": "Review this print for orientation, supports and clearance. Flag anything I should fix before slicing."
        case "build", "cost": "What do I need to make and buy for this build? Separate shortages from unknown stock."
        case "check": "What would resolve this check? Show me the smallest change and how to verify it."
        case "change": "Review this change and show me which other parts it affects."
        case "guide": "Help me follow this guide. Which parts and tools do I need?"
        default: pick == nil ? "Help me understand how this goes together and what I should check next." : "What does this selection mate with? Show me the clearances and any interference."
        }
    }

    var subject: String {
        let mode = view.view == "3d" ? "3D" : (view.view == "build" ? "Materials" : view.view.capitalized)
        return [title ?? project.name, view.name != title ? view.name : nil, mode].compactMap { $0 }.joined(separator: " · ")
    }

    func context(link: String?) -> String {
        var lines = ["\(project.name) — \(project.root)", subject]
        if let note, !note.isEmpty { lines.append(note) }
        for key in ["component", "plate", "layer", "moving", "fixed", "quantity"] {
            if let option = view.options[key] {
                let value = option.string ?? option.number?.formatted(.number.grouping(.never))
                if let value { lines.append("\(key.capitalized): \(value)") }
            }
        }
        if let pick, !pick.isEmpty { lines.append(pick) }
        if let link { lines.append(link) }
        lines.append("Use the project files or connected Bomcad tools. Show your evidence and link to the relevant view.")
        return lines.joined(separator: "\n")
    }

    func link(using engine: Engine) async -> String? {
        var target = view
        target.options["in"] = .string(project.root)
        target.options["project"] = .string(project.id)
        return try? await engine.call("link.format", ["view": JSONValue.object(target.object).any, "carrier": "direct"], as: FormattedLink.self).link
    }
}

struct AgentBriefButton: View {
    let tab: TabModel
    let model: CatalogModel
    @State private var brief: AgentBrief?

    var body: some View {
        Button {
            let view = tab.viewAsItStands
            let title = model.parts.value?.lazy.flatMap(\.items).first { $0.name == view.name }?.title
            brief = AgentBrief(project: tab.project, view: view, title: title, pick: view.view == "3d" ? tab.pick : nil, note: tab.agentNote)
        } label: {
            Label("Ask your agent…", systemImage: "bubble.left.and.text.bubble.right")
                .font(.body.weight(.medium))
                .frame(maxWidth: .infinity)
                .padding(.vertical, 3)
        }
        .buttonStyle(.borderedProminent)
        .tint(Palette.enamel)
        .help("Prepare a question with this part, selection and view to paste into your agent")
        .popover(isPresented: Binding(get: { brief != nil }, set: { if !$0 { brief = nil } }), arrowEdge: .trailing) {
            if let brief { AgentComposer(brief: brief, engine: tab.engine) }
        }
    }
}

private struct AgentComposer: View {
    let brief: AgentBrief
    let engine: Engine
    @State private var question: String
    @State private var expanded = false
    @State private var ready = false
    @State private var link: String?
    @State private var failed = false
    @Environment(\.dismiss) private var dismiss

    init(brief: AgentBrief, engine: Engine) {
        self.brief = brief
        self.engine = engine
        _question = State(initialValue: brief.suggestion)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Ask your agent").font(.title2.weight(.semibold))
            Text(brief.subject).font(.headline).lineLimit(2)
            TextField("What would you like to build or change?", text: $question, axis: .vertical)
                .lineLimit(3...7).textFieldStyle(.roundedBorder).labelsHidden()
            DisclosureGroup("Included with your question", isExpanded: $expanded) {
                ScrollView {
                    Text(brief.context(link: link))
                        .font(.callout).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }.frame(maxHeight: 158)
            }
            Text("Paste into your agent to share this view and local project location. You can do this with the connection off.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            if failed { Text("Couldn’t copy the question. Try again.").foregroundStyle(.red) }
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Copy for Agent") {
                    let board = NSPasteboard.general
                    board.clearContents()
                    if board.setString(question + "\n\n" + brief.context(link: link), forType: .string) { dismiss() }
                    else { failed = true }
                }
                .keyboardShortcut(.return, modifiers: .command)
                .buttonStyle(.borderedProminent).tint(Palette.enamel)
                .disabled(!ready || question.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(18).frame(width: 382)
        .task {
            link = await brief.link(using: engine)
            ready = true
        }
    }
}
