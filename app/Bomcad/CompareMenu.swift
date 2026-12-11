import AppKit
import Engine

/// View › Compare with Previous Version: the tab's model against the version its file had before
/// it last changed, enabled while the engine keeps one.
extension ProjectWindowController {
    @objc func compareWithPrevious(_ sender: Any?) {
        guard let tab else { return }
        var view = tab.viewAsItStands
        view.view = "3d"
        view.options = view.options.filter { !["plate", "layer", "time", "color", "pose", "map"].contains($0.key) }
        view.options["compare"] = .string("difference")
        view.options["was"] = nil
        tab.show(view)
    }
}

/// Whether the model a tab shows has an earlier version the engine keeps: asked when the menu
/// is checked, and again whenever the project changes on disk.
@MainActor
final class PreviousVersions {
    private weak var tab: TabModel?
    private var known: [String: Bool] = [:]
    private var asking: Set<String> = []
    private var following: Task<Void, Never>?
    private static let byTab = NSMapTable<TabModel, PreviousVersions>.weakToStrongObjects()

    static func of(_ tab: TabModel) -> PreviousVersions {
        if let kept = byTab.object(forKey: tab) { return kept }
        let made = PreviousVersions(tab: tab)
        byTab.setObject(made, forKey: tab)
        return made
    }

    private init(tab: TabModel) {
        self.tab = tab
        following = Task { [weak self, engine = tab.engine] in
            for await event in engine.events() where event.name == "project.changed" {
                guard let self else { return }
                self.known = [:]
                _ = self.held()
            }
        }
    }

    deinit { following?.cancel() }

    /// Whether the tab's model has a previous version, as last heard; asks when it is not known.
    func held() -> Bool {
        guard let tab, TabModel.stageViews.contains(tab.current.view), let name = tab.current.name else { return false }
        if let answer = known[name] { return answer }
        if !asking.contains(name) {
            asking.insert(name)
            Task {
                let list = try? await tab.engine.call("versions.list", ["project": tab.project.project, "name": name], as: PreviousOnly.self)
                known[name] = list?.previous != nil
                asking.remove(name)
            }
        }
        return false
    }
}

/// `versions.list`, as far as the menu reads it.
private nonisolated struct PreviousOnly: Decodable, Sendable {
    let previous: String?
}
