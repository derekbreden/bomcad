import Engine
import Foundation

/// Whether the model a tab shows has an earlier version the engine keeps, as last heard: asked
/// again each time it is checked and whenever the project changes on disk, so a version kept or
/// let go shows by the next look.
@MainActor
public final class PreviousVersions {
    private weak var tab: TabModel?
    private var known: [String: Bool] = [:]
    private var asking: Set<String> = []
    private var following: Task<Void, Never>?
    private static let byTab = NSMapTable<TabModel, PreviousVersions>.weakToStrongObjects()

    public static func of(_ tab: TabModel) -> PreviousVersions {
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
                _ = self.held()
            }
        }
    }

    deinit { following?.cancel() }

    /// Whether the tab's model has a previous version, as last heard; asks again.
    public func held() -> Bool {
        guard let tab, TabModel.stageViews.contains(tab.current.view), let name = tab.current.name else { return false }
        if !asking.contains(name) {
            asking.insert(name)
            Task {
                let list = try? await tab.engine.call("versions.list", ["project": tab.project.project, "name": name], as: VersionsList.self)
                known[name] = list?.previous != nil
                asking.remove(name)
            }
        }
        return known[name] ?? false
    }
}
