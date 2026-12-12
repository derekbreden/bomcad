import Design
import Engine
import SwiftUI

/// "Ask your agent…" in the sidebar: a question about what the tab shows.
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
