import Foundation

/// A project with a window open, as link routing sees it.
public struct OpenProjectRef: Hashable, Sendable {
    public let root: String
    public let id: String?

    public init(root: String, id: String?) {
        self.root = FolderPath.standard(root)
        self.id = id
    }
}

/// Where a link goes (`crates/link/LINKS.md`, "Which project").
public enum LinkDestination: Equatable, Sendable {
    /// A project that already has a window.
    case openProject(root: String)
    /// A folder to open as a project, readable through the grant for `grant`.
    case folder(root: String, grant: String)
    /// No granted folder fits: the person chooses one, starting at `suggested` when the link names it.
    case chooseFolder(suggested: String?)
}

/// Decides which project a link opens in, without touching any file.
public enum LinkRouting {
    public static func destination(
        for view: ViewSpec, open: [OpenProjectRef], grants: BookmarkStore, frontmost: String?
    ) -> LinkDestination {
        let folder = view.options["in"]?.string.flatMap { $0.hasPrefix("/") ? FolderPath.standard($0) : nil }
        let projectID = view.options["project"]?.string

        if let folder {
            if open.contains(where: { $0.root == folder }) { return .openProject(root: folder) }
            if let grant = grants.grant(covering: folder) { return .folder(root: folder, grant: grant.path) }
        }
        if let projectID {
            if let project = open.first(where: { $0.id == projectID }) { return .openProject(root: project.root) }
            if let grant = grants.grant(forProjectID: projectID) { return .folder(root: grant.path, grant: grant.path) }
        }
        if folder == nil, projectID == nil, let frontmost {
            return .openProject(root: FolderPath.standard(frontmost))
        }
        return .chooseFolder(suggested: folder)
    }

    /// Of a project's tabs, the one a link should bring forward instead of opening another.
    public static func tab<Tab>(showing view: ViewSpec, among tabs: [(tab: Tab, view: ViewSpec)]) -> Tab? {
        tabs.first { $0.view.showsSameThing(as: view) }?.tab
    }

    /// The link's view without the keys that say which project it is in, as a tab shows it.
    public static func viewInProject(_ view: ViewSpec) -> ViewSpec {
        var view = view
        view.options["in"] = nil
        view.options["project"] = nil
        return view
    }
}
