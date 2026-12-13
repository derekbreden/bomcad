import Agents
import Books
import Details
import Engine
import Catalog
import Part3D
import PartFit
import PartPrint
import Places
import Remote
import SwiftUI

/// What one tab's panes show: what it is waiting for, why it failed, or the tab itself.
@Observable
final class TabSlot {
    enum Phase {
        case waiting(String)
        case failed(EngineError)
        case ready(TabModel)
    }

    let materials = MaterialsWorkspace()
    let fit = FitWorkspace()
    var phase: Phase = .waiting("Opening the project…")
    /// The project's folder name, shown before the engine answers.
    var folderName = ""
    @ObservationIgnored var retry: () -> Void = {}
    @ObservationIgnored var chooseFolder: () -> Void = {}
    @ObservationIgnored var close: () -> Void = {}

    var tab: TabModel? {
        if case .ready(let tab) = phase { tab } else { nil }
    }
}

/// The views that draw on the stage, by the `view` of a link.
let stageModes = ["3d", "print", "fit"]

/// The sidebar column: the area's sidebar once the project is open, and until then the
/// project's name and the agents row by themselves.
struct SidebarPane: View {
    let slot: TabSlot

    var body: some View {
        if let tab = slot.tab {
            SidebarView(tab: tab)
                .environment(\.projectMenuActions, menuActions)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            Spacer()
                .safeAreaInset(edge: .top, spacing: 0) {
                    ProjectHeader(name: slot.folderName)
                }
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    VStack(spacing: 11) {
                        AgentsStatusButton(engine: AppModel.shared.engine)
                        RemoteStatusButton(engine: AppModel.shared.engine)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16)
                    .padding(.vertical, 10)
                }
        }
    }

    private var menuActions: ProjectMenuActions {
        let isSample = slot.tab.map { AppModel.shared.sessions[FolderPath.standard($0.project.root)]?.isSample == true } ?? false
        return ProjectMenuActions(
            openFolder: { AppModel.shared.chooseFolder() },
            recent: AppModel.shared.existingRecent().map { URL(fileURLWithPath: $0.path) },
            openRecent: { AppModel.shared.openRecent(path: $0.path) },
            saveSampleCopy: isSample ? { AppModel.shared.saveSampleCopy() } : nil)
    }
}

/// The project's name at the top of the sidebar, with its menu.
struct ProjectHeader: View {
    let name: String

    var body: some View {
        Menu {
            Button("Open Folder…") { AppModel.shared.chooseFolder() }
            let recent = AppModel.shared.existingRecent()
            if !recent.isEmpty {
                Section("Recent projects") {
                    ForEach(recent, id: \.path) { grant in
                        Button(grant.name) { AppModel.shared.openRecent(path: grant.path) }
                    }
                }
            }
            Divider()
            Button("Reveal in Finder") { NSApp.sendAction(#selector(ProjectWindowController.revealProject(_:)), to: nil, from: nil) }
        } label: {
            Text(name)
                .font(.headline)
                .lineLimit(1)
        }
        .menuStyle(.button)
        .buttonStyle(.borderless)
        .fixedSize()
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .accessibilityHint("Open another folder, a recent project, or reveal this one in Finder")
    }
}

/// The content column: the tab's view, or what it is waiting for, or why it failed.
struct ContentPane: View {
    let slot: TabSlot

    var body: some View {
        switch slot.phase {
        case .waiting(let what):
            ProgressView(what)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .failed(let error):
            ContentUnavailableView {
                Label("Couldn't open “\(slot.folderName)”", systemImage: "exclamationmark.triangle")
            } description: {
                Text(error.description)
            } actions: {
                Button("Try Again") { slot.retry() }
                if error.code == "unreadable" {
                    Button("Choose Folder…") { slot.chooseFolder() }
                }
                Button("Close Tab") { slot.close() }
            }
        case .ready(let tab):
            TabContent(tab: tab).environment(slot.materials).environment(slot.fit)
        }
    }
}

/// Routes a tab to the area that draws its view.
struct TabContent: View {
    let tab: TabModel

    var body: some View {
        switch tab.current.view {
        case "parts" where tab.current.name != nil: CatalogRecord(tab: tab)
        case "3d": Part3DView(tab: tab)
        case "print": PartPrintView(tab: tab)
        case "fit": PartFitView(tab: tab)
        case "books": BooksWorkspaceView(tab: tab)
        default: PlaceView(tab: tab)
        }
    }
}

/// The inspector column.
struct InspectorPane: View {
    let slot: TabSlot

    var body: some View {
        if let tab = slot.tab {
            if ["build", "cost"].contains(tab.current.view) {
                MaterialsInspector(tab: tab, workspace: slot.materials)
            } else if tab.current.view == "books" {
                BooksInspectorPane(tab: tab)
            } else {
                DetailsView(tab: tab).environment(slot.fit)
            }
        } else {
            Color.clear
        }
    }
}
