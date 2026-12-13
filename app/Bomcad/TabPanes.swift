import Books
import Catalog
import Design
import Details
import Engine
import Part3D
import PartFit
import PartPrint
import Places
import SwiftUI

enum WindowArea: String, CaseIterable {
    case engineering = "Engineering"
    case operations = "Operations"
    case books = "Books"

    var symbol: String {
        switch self {
        case .engineering: "cube.fill"
        case .operations: "building.2.fill"
        case .books: "books.vertical.fill"
        }
    }

    static func area(for view: ViewSpec?) -> Self {
        switch view?.view {
        case "erp": .operations
        case "books": .books
        default: .engineering
        }
    }
}

/// What one tab's panes show: what it is waiting for, why it failed, or the tab itself.
@Observable
final class TabSlot {
    enum Phase {
        case waiting(String)
        case failed(EngineError)
        case ready(TabModel)
    }

    struct RevisionTarget: Identifiable {
        let id: String
    }

    var revisionTarget: RevisionTarget?
    func requestRevision(_ part: String) { revisionTarget = RevisionTarget(id: part) }

    var books: BooksModel?
    var operations: ErpWorkbenchModel?
    var showsSidebar = true
    var initialArea = WindowArea.engineering
    var area: WindowArea { tab.map { .area(for: $0.current) } ?? initialArea }
    @ObservationIgnored var switchArea: @MainActor @Sendable (WindowArea) -> Void = { _ in }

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

/// The first menu selects the area. Its source and destinations belong to that area.
struct SidebarPane: View {
    let slot: TabSlot

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            AreaSwitcher(area: slot.area, choose: slot.switchArea)
            if let tab = slot.tab {
                if let books = slot.books {
                    BooksSidebar(model: books)
                } else {
                    FolderSource(tab: tab, operations: slot.area == .operations ? slot.operations : nil)
                    if slot.area == .operations, let operations = slot.operations {
                        OperationsSidebar(model: operations)
                    } else {
                        SidebarView(tab: tab)
                    }
                }
            } else if slot.area != .books {
                Text(slot.folderName)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .padding(.horizontal, 20)
                    .foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}

private struct AreaSwitcher: View {
    let area: WindowArea
    let choose: @MainActor @Sendable (WindowArea) -> Void
    @State private var hovered = false

    var body: some View {
        Menu {
            Picker("Area", selection: Binding(get: { area }, set: choose)) {
                ForEach(WindowArea.allCases, id: \.self) { item in
                    Label(item.rawValue, systemImage: item.symbol).tag(item)
                }
            }
            .pickerStyle(.inline)
        } label: {
            HStack(spacing: 10) {
                Image(systemName: area.symbol)
                    .font(.system(size: 19, weight: .medium))
                    .foregroundStyle(Palette.marine.gradient)
                    .frame(width: 18)
                    .accessibilityHidden(true)
                Text(area.rawValue)
                    .font(.system(size: 18, weight: .bold))
                    .lineLimit(1)
                Spacer(minLength: 4)
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, 10)
            .frame(height: 38)
            .background(Color.primary.opacity(hovered ? 0.06 : 0), in: .rect(cornerRadius: 9))
            .contentShape(.rect)
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .onHover { hovered = $0 }
        .padding(.horizontal, 10)
        .padding(.top, 4)
        .padding(.bottom, 4)
        .accessibilityLabel("Area")
        .accessibilityValue(area.rawValue)
        .help("Switch between Engineering, Operations and Books")
    }
}

private struct FolderSource: View {
    let tab: TabModel
    let operations: ErpWorkbenchModel?

    var body: some View {
        let app: AppModel = .shared
        let root = tab.project.root
        let isSample = app.sessions[FolderPath.standard(root)]?.isSample == true
        let workspace = operations != nil
        let name = operations?.overview.value?.workspaceName ?? tab.project.name
        let view = workspace ? ViewSpec(view: "erp") : nil
        SidebarSource(
            title: workspace ? "Workspace" : "Project folder", name: name, systemImage: "folder",
            detail: isSample ? "Sample project" : nil
        ) {
            Text((root as NSString).abbreviatingWithTildeInPath)
            Divider()
            Button(workspace ? "Open Workspace…" : "Open Project Folder…", systemImage: "folder") {
                app.chooseFolder(then: view)
            }
            let recent = app.existingRecent().filter { $0.path != root }
            if !recent.isEmpty {
                Section("Recent Folders") {
                    ForEach(recent, id: \.path) { grant in
                        Button(grant.name) { app.openRecent(path: grant.path, view: view) }
                            .help(grant.path)
                    }
                }
            }
            Divider()
            if isSample {
                Button("Save a Copy of the Sample…", systemImage: "square.on.square") { app.saveSampleCopy() }
            }
            Button("Reveal in Finder", systemImage: "magnifyingglass") {
                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: root)])
            }
        }
        .help(root)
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
            TabContent(tab: tab, slot: slot)
                .environment(slot.materials)
                .environment(slot.fit)
                .environment(\.requestPartRevision, slot.requestRevision)
                .sheet(item: Binding(get: { slot.revisionTarget }, set: { slot.revisionTarget = $0 })) { target in
                    RevisionRequestsPanel(tab: tab, part: target.id)
                }
        }
    }
}

/// Routes a tab to the area that draws its view.
struct TabContent: View {
    let tab: TabModel
    let slot: TabSlot

    var body: some View {
        switch tab.current.view {
        case "parts" where tab.current.name != nil: CatalogRecord(tab: tab)
        case "3d": Part3DView(tab: tab)
        case "print": PartPrintView(tab: tab)
        case "fit": PartFitView(tab: tab)
        case "books":
            if let books = slot.books {
                BooksWorkspaceView(tab: tab, model: books, showsSidebar: slot.showsSidebar) { root, part in
                    AppModel.shared.route(ViewSpec(view: "3d", name: part, options: ["in": .string(root)]))
                }
            }
        case "erp":
            if let operations = slot.operations {
                ErpWorkbenchView(tab: tab, model: operations, showsSidebar: slot.showsSidebar) {
                    AppModel.shared.chooseFolder(then: ViewSpec(view: "erp"))
                }
            }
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
            } else if let books = slot.books {
                BooksInspectorPane(model: books)
            } else if tab.current.view == "erp", let operations = slot.operations {
                OperationsInspector(model: operations)
            } else {
                DetailsView(tab: tab)
                    .environment(slot.fit)
                    .environment(\.requestPartRevision, slot.requestRevision)
            }
        } else {
            Color.clear
        }
    }
}
