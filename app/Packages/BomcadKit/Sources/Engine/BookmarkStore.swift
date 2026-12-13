import Foundation

/// Folder paths compared the way the app grants access: whole path components, no trailing slash.
public enum FolderPath {
    /// The path with `.`, `..` and symbolic links (such as `/tmp` for `/private/tmp`) worked out
    /// and no trailing slash.
    public static func standard(_ path: String) -> String {
        let standard = URL(fileURLWithPath: path).standardizedFileURL.resolvingSymlinksInPath().path(percentEncoded: false)
        return standard.count > 1 && standard.hasSuffix("/") ? String(standard.dropLast()) : standard
    }

    /// Whether `path` is `folder` or anything inside it.
    public static func contains(_ folder: String, _ path: String) -> Bool {
        let folder = standard(folder)
        let path = standard(path)
        if folder == "/" { return path.hasPrefix("/") }
        return path == folder || path.hasPrefix(folder + "/")
    }

    /// A Books company folder (either a v2 company vault or a legacy Books vault) stays in Books.
    public static func isCompanyFolder(_ folder: URL) -> Bool {
        let fm = FileManager.default
        let isLegacy = ["vault.json", "server.sqlite"].allSatisfy {
            fm.fileExists(atPath: folder.appending(path: $0).path(percentEncoded: false))
        }
        if isLegacy { return true }
        return fm.fileExists(atPath: folder.appending(path: "books-company.json").path(percentEncoded: false))
    }

    /// Whether a project's folder is still where it was: a folder at `path`, not in the Trash.
    /// One that is gone is neither reopened at launch nor offered as a recent project.
    public static func isThere(_ path: String) -> Bool {
        var folder: ObjCBool = false
        return FileManager.default.fileExists(atPath: path, isDirectory: &folder) && folder.boolValue
            && !path.contains("/.Trash/")
    }
}

/// A folder the person chose, and the security-scoped bookmark that reopens it.
public struct FolderGrant: Codable, Hashable, Sendable {
    public var path: String
    public var bookmark: Data
    /// The folder's name as shown in Open Recent.
    public var name: String
    /// The project id the engine reported for it, once opened.
    public var projectID: String?
    public var lastOpened: Date

    public init(path: String, bookmark: Data, name: String, projectID: String? = nil, lastOpened: Date) {
        self.path = FolderPath.standard(path)
        self.bookmark = bookmark
        self.name = name
        self.projectID = projectID
        self.lastOpened = lastOpened
    }
}

/// Every folder the person has granted, newest first: the source of Open Recent and of the
/// folders a link may open without asking.
public struct BookmarkStore: Codable, Hashable, Sendable {
    public private(set) var grants: [FolderGrant]

    /// How many folders Open Recent lists.
    public static let recentLimit = 10
    /// How many grants are kept; the oldest beyond this are forgotten.
    public static let keptLimit = 50

    public init(grants: [FolderGrant] = []) {
        self.grants = grants.sorted { $0.lastOpened > $1.lastOpened }
    }

    /// The projects to list in Open Recent and the welcome window.
    public var recent: [FolderGrant] { Array(grants.prefix(Self.recentLimit)) }

    /// The projects to list in Open Recent and the welcome window, of those `keep` says are
    /// still there.
    public func recent(where keep: (FolderGrant) -> Bool) -> [FolderGrant] {
        Array(grants.lazy.filter(keep).prefix(Self.recentLimit))
    }

    /// The grant for exactly this folder.
    public func grant(for path: String) -> FolderGrant? {
        let path = FolderPath.standard(path)
        return grants.first { $0.path == path }
    }

    /// The innermost granted folder that holds `path`, if any.
    public func grant(covering path: String) -> FolderGrant? {
        grants
            .filter { FolderPath.contains($0.path, path) }
            .max { $0.path.count < $1.path.count }
    }

    /// The most recently opened folder whose project has this id.
    public func grant(forProjectID id: String) -> FolderGrant? {
        grants.first { $0.projectID == id }
    }

    /// Adds a folder the person chose, or marks it opened now.
    public mutating func record(path: String, bookmark: Data, name: String, at date: Date = .now) {
        let path = FolderPath.standard(path)
        let projectID = grant(for: path)?.projectID
        grants.removeAll { $0.path == path }
        grants.insert(FolderGrant(path: path, bookmark: bookmark, name: name, projectID: projectID, lastOpened: date), at: 0)
        if grants.count > Self.keptLimit { grants.removeLast(grants.count - Self.keptLimit) }
    }

    /// Marks a folder covered by a grant as opened now, so it rises in Open Recent.
    public mutating func touch(path: String, at date: Date = .now) {
        let path = FolderPath.standard(path)
        guard let index = grants.firstIndex(where: { $0.path == path }) else { return }
        var grant = grants.remove(at: index)
        grant.lastOpened = date
        grants.insert(grant, at: 0)
    }

    /// Replaces a stale bookmark with a fresh one for the same folder.
    public mutating func refresh(path: String, bookmark: Data) {
        let path = FolderPath.standard(path)
        guard let index = grants.firstIndex(where: { $0.path == path }) else { return }
        grants[index].bookmark = bookmark
    }

    /// Notes the project id the engine reported for a granted folder.
    public mutating func note(projectID: String, for path: String) {
        let path = FolderPath.standard(path)
        guard let index = grants.firstIndex(where: { $0.path == path }) else { return }
        grants[index].projectID = projectID
    }

    /// Forgets a folder: it leaves Open Recent, and links into it ask again.
    public mutating func forget(path: String) {
        let path = FolderPath.standard(path)
        grants.removeAll { $0.path == path }
    }

    /// Forgets every folder.
    public mutating func forgetAll() {
        grants.removeAll()
    }
}
