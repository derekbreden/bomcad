import AppKit
import Engine

/// One open project: its folder access, the engine's handle for it, its file watcher, and the
/// windows that show it. Opens when its first window opens and closes with its last.
@Observable
final class ProjectSession {
    enum State {
        case opening
        case open(ProjectInfo)
        case failed(EngineError)
    }

    let root: URL
    let isSample: Bool
    private(set) var state: State = .opening
    @ObservationIgnored private(set) var windows: [ProjectWindowController] = []
    @ObservationIgnored private var lease: FolderLease?
    @ObservationIgnored private var watcher: FolderWatcher?
    @ObservationIgnored private var summaryTask: Task<Void, Never>?
    @ObservationIgnored private weak var app: AppModel?

    init(root: URL, lease: FolderLease?, isSample: Bool, app: AppModel) {
        self.root = root
        self.lease = lease
        self.isSample = isSample
        self.app = app
    }

    var engine: Engine { AppModel.shared.engine }

    /// The folder's name, shown before the engine has answered.
    var folderName: String { root.lastPathComponent }

    var info: ProjectInfo? {
        if case .open(let info) = state { info } else { nil }
    }

    /// Asks the engine to open the project.
    func start() {
        summaryTask?.cancel()
        state = .opening
        notifyWindows()
        Task {
            do {
                let info: ProjectInfo = try await engine.call("project.open", ["root": root.path(percentEncoded: false)])
                state = .open(info)
                if !isSample { app?.note(projectID: info.id, root: root.path(percentEncoded: false)) }
                startWatching()
            } catch let error as EngineError {
                state = .failed(error)
            } catch {
                state = .failed(EngineError(code: "internal", message: error.localizedDescription))
            }
            notifyWindows()
        }
    }

    private func startWatching() {
        let events = engine.events()
        summaryTask = Task { [weak self] in
            for await event in events where event.name == "project.changed" {
                guard let self, let info, let notice = try? event.decode(ProjectNotice.self),
                    notice.project == info.project else { continue }
                do {
                    // Opening a known root returns the current summary for the same handle.
                    let updated: ProjectInfo = try await engine.call("project.open", ["root": info.root])
                    guard !Task.isCancelled, updated.project == info.project, updated != info else { continue }
                    state = .open(updated)
                    for window in windows {
                        if let tab = window.tab { tab.updateProject(updated) }
                        else { window.sessionDidChange() }
                    }
                } catch {
                    AppModel.log.error("Couldn’t refresh the project summary: \(describe(error), privacy: .public)")
                }
            }
        }
        watcher = FolderWatcher(root: root) { [weak self] paths in self?.refresh(paths) }
    }

    private func notifyWindows() {
        for window in windows { window.sessionDidChange() }
    }

    /// Hands the engine the files that changed; it decides what that means.
    private func refresh(_ paths: [String]) {
        guard let info else { return }
        Task {
            do {
                let _: RefreshResult = try await engine.call("project.refresh", ["project": info.project, "paths": paths])
            } catch {
                AppModel.log.error("project.refresh failed: \(describe(error), privacy: .public)")
            }
        }
    }

    /// Open the first root model or browse what the project contains.
    func firstView() async -> ViewSpec {
        guard let info else { return ViewSpec(view: "parts") }
        if !info.places.contains("parts"), let place = info.places.first(where: Place.all.contains) {
            return ViewSpec(view: Place.view(of: place))
        }
        guard let list = try? await engine.call("parts.list", ["project": info.project], as: PartsList.self),
            let first = list.sections.first?.items.first
        else { return ViewSpec(view: "parts") }
        return first.views.contains("3d") ? ViewSpec(view: "3d", name: first.name) : ViewSpec(view: "parts")
    }

    // MARK: Windows and tabs

    /// Brings the project forward. A view from a link goes to the tab that already shows the same
    /// thing, or a new tab; any other view opens in a new tab.
    func show(_ view: ViewSpec?, fromLink: Bool = false) {
        guard let view else {
            if let window = windows.first?.window {
                window.makeKeyAndOrderFront(nil)
            } else {
                openTab(nil)
            }
            return
        }
        if let existing = LinkRouting.tab(showing: view, among: windows.map { ($0, $0.currentView) }) {
            existing.show(view)
            existing.window?.makeKeyAndOrderFront(nil)
            NSApp.activate()
            if fromLink { existing.focusContent() }
            return
        }
        openTab(view)
        if fromLink { NSApp.activate() }
    }

    /// Opens a tab on `view` beside `neighbour`, or in the project's frontmost window, or in a
    /// new window when the project has none.
    @discardableResult
    func openTab(_ view: ViewSpec?, history: TabModel.History = .init(), beside neighbour: NSWindow? = nil, frame: NSRect? = nil)
        -> ProjectWindowController
    {
        let controller = ProjectWindowController(session: self, view: view, history: history)
        let anchor = neighbour ?? frontmostWindow
        windows.append(controller)
        guard let window = controller.window else { return controller }
        if let anchor, anchor.isVisible {
            anchor.addTabbedWindow(window, ordered: .above)
        } else if let frame {
            window.setFrame(frame, display: false)
        } else {
            window.center()
        }
        window.makeKeyAndOrderFront(nil)
        controller.focusContent()
        AppModel.shared.stateDidChange()
        return controller
    }

    private var frontmostWindow: NSWindow? {
        NSApp.orderedWindows.first { window in windows.contains { $0.window == window } }
    }

    /// Opens the tabs saved when the app last quit.
    func restore(_ group: SavedWindows.Group) {
        var controllers: [ProjectWindowController] = []
        for tab in group.tabs {
            let controller = openTab(tab.view, history: tab.history, beside: controllers.last?.window, frame: NSRectFromString(group.frame))
            controllers.append(controller)
        }
        if controllers.indices.contains(group.selected) { controllers[group.selected].window?.makeKeyAndOrderFront(nil) }
    }

    func windowDidClose(_ controller: ProjectWindowController) {
        windows.removeAll { $0 === controller }
        AppModel.shared.stateDidChange()
        if windows.isEmpty { close() }
    }

    /// Tries to open the project again after it failed.
    func retry() {
        guard case .failed = state else { return }
        if lease == nil, !isSample, !AppModel.isBooksWorkspace(root.path(percentEncoded: false)) {
            lease = app?.lease(for: root.path(percentEncoded: false))
            if lease == nil {
                fail(AppModel.unavailable(root))
                return
            }
        }
        start()
    }

    /// Marks the project as one that cannot be opened, without asking the engine.
    func fail(_ error: EngineError) {
        state = .failed(error)
        notifyWindows()
    }

    /// Opens the project again through a folder the person just chose.
    func reopen(lease: FolderLease) {
        self.lease?.end()
        self.lease = lease
        start()
    }

    private func close() {
        summaryTask?.cancel()
        summaryTask = nil
        watcher?.stop()
        watcher = nil
        if let info {
            let engine = engine
            Task { _ = try? await engine.call("project.close", ["project": info.project], as: EmptyResult.self) }
        }
        lease?.end()
        lease = nil
        app?.sessionDidClose(self)
    }
}

private nonisolated struct ProjectNotice: Decodable {
    let project: String
}
