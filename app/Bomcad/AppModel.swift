import AppKit
import Books
import Engine
import os
import StepImport

/// The app's state: the engine, the folders the person granted, and the open projects.
@Observable
final class AppModel {
    /// The one model, set when the app starts.
    private(set) static var shared: AppModel!

    let engine: Engine
    private(set) var bookmarks: BookmarkStore
    /// Open projects by their standard root path.
    private(set) var sessions: [String: ProjectSession] = [:]
    /// Links and folders being worked out (parsing, waiting for the person to choose).
    private(set) var pendingOpens = 0
    @ObservationIgnored private var saveScheduled = false
    @ObservationIgnored private var quitting = false

    private static let bookmarksKey = "folderGrants"
    static let log = Logger(subsystem: "com.bomcad.mac.app", category: "app")

    init() throws {
        let cache = URL.cachesDirectory.appending(path: "Engine", directoryHint: .isDirectory)
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""
        engine = try Engine(cacheDirectory: cache, appVersion: version)
        do {
            try StepConverter(folder: StepConverter.bundledFolder).register(with: engine)
        } catch {
            Self.log.error("STEP files cannot be read: \(error, privacy: .public)")
        }
        bookmarks = Self.loadBookmarks()
        Self.shared = self
        let limit = UserDefaults.standard.object(forKey: Preferences.earlierVersionsLimit) as? Int ?? Preferences.earlierVersionsDefault
        Task { [engine] in _ = try? await engine.call("versions.storage", ["limit": limit], as: VersionStorage.self) }
    }

    var hasProjectWindows: Bool { sessions.values.contains { !$0.windows.isEmpty } }
    var isOpeningSomething: Bool { pendingOpens > 0 }

    /// The last active tab backed by a user folder, including when Books is in front.
    var frontmostProject: ProjectWindowController? {
        NSApp.orderedWindows.lazy.compactMap { $0.windowController as? ProjectWindowController }
            .first { !$0.session.isBooks }
    }

    // MARK: Opening folders

    /// Asks the person for a project's folder again, for a project that could not be opened, and
    /// moves its tabs to the folder chosen.
    func chooseFolder(replacing session: ProjectSession) {
        let root = session.root.path(percentEncoded: false)
        let parent = (root as NSString).deletingLastPathComponent
        let suggested = FileManager.default.fileExists(atPath: root) ? root : parent
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Open"
        panel.message = "Choose the folder of “\(session.folderName)”. Bomcad reads only the folders you open."
        panel.directoryURL = URL(fileURLWithPath: suggested, isDirectory: true)
        pendingOpens += 1
        panel.begin { [self] response in
            pendingOpens -= 1
            guard response == .OK, let url = panel.url, !openAsBooks(url) else { return }
            remember(folder: url)
            let key = FolderPath.standard(url.path(percentEncoded: false))
            if key == FolderPath.standard(root) {
                session.reopen(lease: FolderLease(url: url))
                return
            }
            let tabs = session.windows.map(\.savedTab)
            let windows = session.windows
            let moved = open(root: url, lease: FolderLease(url: url), view: nil, show: false)
            for tab in tabs { moved.openTab(tab.view, saved: tab) }
            for controller in windows { controller.window?.close() }
        }
    }

    /// Asks the person for a folder and opens it.
    func chooseFolder(suggested: String? = nil, message: String? = nil, then view: ViewSpec? = nil) {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Open"
        panel.message = message ?? (view?.view == "erp"
            ? "Choose the workspace folder for Operations."
            : "Choose a project folder. Bomcad reads only the folders you open.")
        if let suggested { panel.directoryURL = URL(fileURLWithPath: suggested, isDirectory: true) }
        pendingOpens += 1
        panel.begin { [self] response in
            pendingOpens -= 1
            guard response == .OK, let url = panel.url else { return }
            grantAndOpen(folder: url, view: view)
        }
    }

    /// Opens a folder the person just chose, remembering it so it can be opened again.
    func grantAndOpen(folder url: URL, view: ViewSpec? = nil) {
        guard !openAsBooks(url) else { return }
        remember(folder: url)
        open(root: url, lease: FolderLease(url: url), view: view)
    }

    /// Keeps a bookmark to a folder the person chose, so it opens again without asking.
    /// Requests read-write security-scoped access (matching the app's user-selected read-write
    /// entitlement) and falls back to read-only if the volume forbids writes.
    private func makeBookmark(for url: URL) throws -> Data {
        if let rw = try? url.bookmarkData(
            options: [.withSecurityScope], includingResourceValuesForKeys: nil, relativeTo: nil)
        {
            return rw
        }
        return try url.bookmarkData(
            options: [.withSecurityScope, .securityScopeAllowOnlyReadAccess], includingResourceValuesForKeys: nil, relativeTo: nil)
    }

    private func remember(folder url: URL) {
        do {
            let bookmark = try makeBookmark(for: url)
            bookmarks.record(path: url.path(percentEncoded: false), bookmark: bookmark, name: url.lastPathComponent)
            saveBookmarks()
        } catch {
            Self.log.error("No bookmark for \(url.path(percentEncoded: false), privacy: .public): \(error.localizedDescription, privacy: .public)")
        }
    }

    /// Opens a project from Open Recent or the welcome window.
    func openRecent(path: String, view: ViewSpec? = nil) {
        if let session = sessions[FolderPath.standard(path)] {
            session.show(view)
            return
        }
        guard let grant = bookmarks.grant(for: path) else { return }
        guard let url = resolve(grant) else {
            let alert = NSAlert()
            alert.messageText = "Couldn't find “\(grant.name)”"
            alert.informativeText = "It may have been moved, renamed or deleted. Choose the folder again to open it."
            alert.addButton(withTitle: "Choose Folder…")
            alert.addButton(withTitle: "Cancel")
            if alert.runModal() == .alertFirstButtonReturn {
                chooseFolder(suggested: (grant.path as NSString).deletingLastPathComponent, then: view)
            }
            return
        }
        let lease = FolderLease(url: url)
        if openAsBooks(url) {
            lease.end()
            return
        }
        bookmarks.touch(path: url.path(percentEncoded: false))
        saveBookmarks()
        open(root: url, lease: lease, view: view)
    }

    /// Opens a folder inside a granted folder, reading it through that grant.
    func open(root: String, grant: String, view: ViewSpec?) {
        let root = FolderPath.standard(root)
        if let session = sessions[root] {
            session.show(view)
            return
        }
        guard let granted = bookmarks.grant(for: grant), let url = resolve(granted) else {
            chooseFolder(suggested: root, then: view)
            return
        }
        let folder = URL(fileURLWithPath: root, isDirectory: true)
        let lease = FolderLease(url: url)
        if openAsBooks(folder) {
            lease.end()
            return
        }
        bookmarks.touch(path: grant)
        saveBookmarks()
        open(root: folder, lease: lease, view: view)
    }

    /// Copies the sample to a folder the person names, script and README included, and opens the
    /// copy as an ordinary project, which the person and their agents can change and rebuild.
    func saveSampleCopy() {
        pendingOpens += 1
        Task {
            defer { pendingOpens -= 1 }
            let sample: SampleProject
            do {
                sample = try await engine.call("project.sample")
            } catch {
                presentFailure("Couldn't copy the sample", error)
                return
            }
            let panel = NSSavePanel()
            panel.nameFieldStringValue = "pump-mount"
            panel.canCreateDirectories = true
            panel.message = "Choose where to keep your own copy of the sample. Bomcad opens the copy; you and your agents can change it."
            let response = await withCheckedContinuation { done in panel.begin { done.resume(returning: $0) } }
            guard response == .OK, let url = panel.url else { return }
            do {
                // The panel has asked the person before naming a folder that is already there.
                if FileManager.default.fileExists(atPath: url.path(percentEncoded: false)) {
                    try FileManager.default.trashItem(at: url, resultingItemURL: nil)
                }
                try FileManager.default.copyItem(at: URL(fileURLWithPath: sample.root, isDirectory: true), to: url)
            } catch {
                presentFailure("Couldn't copy the sample", error)
                return
            }
            grantAndOpen(folder: url)
        }
    }

    /// Only the standalone window belongs to the app. A company folder still needs its own grant.
    private static var booksWorkspace: URL {
        URL.applicationSupportDirectory
            .appending(path: "Bomcad", directoryHint: .isDirectory)
            .appending(path: "BooksWorkspace", directoryHint: .isDirectory)
    }

    static func isBooksWorkspace(_ root: String) -> Bool {
        FolderPath.standard(root) == FolderPath.standard(booksWorkspace.path(percentEncoded: false))
    }

    /// A company picked in a folder panel needs its own grant and never becomes a CAD project.
    private func openAsBooks(_ url: URL) -> Bool {
        let path = FolderPath.standard(url.path(percentEncoded: false))
        if Self.isBooksWorkspace(path) {
            openBooksWorkspace()
            return true
        }
        guard FolderPath.isCompanyFolder(url) else { return false }
        BooksCompanyRegistry.shared.grantAccess(to: url)
        openBooksWorkspace(companyPath: path)
        return true
    }

    private func booksSession() -> ProjectSession? {
        let dir = Self.booksWorkspace
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            try? FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: dir.path(percentEncoded: false))
        } catch {
            presentFailure("Couldn't prepare the Books workspace", error)
            return nil
        }
        return open(root: dir, lease: nil, view: nil, show: false)
    }

    /// A linked company opens beside any company already in use. Reopening Books
    /// without a project brings its selected tab forward.
    func openBooksWorkspace(linkedProjectRoot: String? = nil, companyPath: String? = nil) {
        guard let session = booksSession() else { return }
        let path = companyPath ?? linkedProjectRoot.flatMap { BooksCompanyRegistry.shared.linkedCompanyPath(forProjectRoot: $0) }
        let selected = session.frontmostWindow?.windowController as? ProjectWindowController
        let existing: ProjectWindowController?
        if let path {
            existing = selected?.companyPath == path ? selected : session.windows.first { $0.companyPath == path }
        } else {
            existing = selected ?? session.windows.first
        }
        if let existing {
            existing.focusBooks(from: linkedProjectRoot)
            return
        }
        let books = ViewSpec(view: "books")
        let saved = SavedWindows.Tab(view: books, history: .init(), companyPath: path, linkedProjectRoot: linkedProjectRoot)
        session.openTab(books, saved: saved)
    }

    /// Opens the sample project the engine carries.
    func openSample() {
        pendingOpens += 1
        Task {
            defer { pendingOpens -= 1 }
            do {
                let sample: SampleProject = try await engine.call("project.sample")
                open(root: URL(fileURLWithPath: sample.root, isDirectory: true), lease: nil, view: nil, isSample: true)
            } catch {
                presentFailure("Couldn't open the sample", error)
            }
        }
    }

    func forgetRecentProjects() {
        bookmarks.forgetAll()
        saveBookmarks()
    }

    func forgetRecent(path: String) {
        bookmarks.forget(path: path)
        saveBookmarks()
    }

    @discardableResult
    private func open(root: URL, lease: FolderLease?, view: ViewSpec?, isSample: Bool = false, show: Bool = true) -> ProjectSession {
        let key = FolderPath.standard(root.path(percentEncoded: false))
        if let session = sessions[key] {
            if case .failed = session.state {
                if let lease {
                    session.reopen(lease: lease)
                } else if Self.isBooksWorkspace(key) {
                    session.retry()
                }
            } else {
                lease?.end()
            }
            if show { session.show(view) }
            return session
        }
        let session = ProjectSession(root: URL(fileURLWithPath: key, isDirectory: true), lease: lease, isSample: isSample, app: self)
        sessions[key] = session
        session.start()
        if show { session.show(view) }
        WelcomeWindowController.shared.close()
        return session
    }

    /// Resolves a grant's bookmark, refreshing it when the system says it is stale.
    private func resolve(_ grant: FolderGrant) -> URL? {
        var stale = false
        guard
            let url = try? URL(
                resolvingBookmarkData: grant.bookmark, options: [.withSecurityScope, .withoutUI], relativeTo: nil,
                bookmarkDataIsStale: &stale)
        else { return nil }
        if stale {
            let accessing = url.startAccessingSecurityScopedResource()
            defer { if accessing { url.stopAccessingSecurityScopedResource() } }
            if let fresh = try? makeBookmark(for: url) {
                let path = url.path(percentEncoded: false)
                if FolderPath.standard(path) == grant.path {
                    bookmarks.refresh(path: grant.path, bookmark: fresh)
                } else {
                    bookmarks.forget(path: grant.path)
                    bookmarks.record(path: path, bookmark: fresh, name: url.lastPathComponent)
                }
                saveBookmarks()
            }
        }
        return url
    }

    /// The recent projects whose folders are still there: one deleted, or moved to the Trash, is
    /// left out.
    func existingRecent() -> [FolderGrant] {
        bookmarks.recent { grant in
            var stale = false
            guard
                let url = try? URL(
                    resolvingBookmarkData: grant.bookmark, options: [.withSecurityScope, .withoutUI, .withoutMounting], relativeTo: nil,
                    bookmarkDataIsStale: &stale)
            else { return false }
            let path = url.path(percentEncoded: false)
            guard !Self.isBooksWorkspace(path), FolderPath.isThere(path) else { return false }
            let lease = FolderLease(url: url)
            defer { lease.end() }
            return !FolderPath.isCompanyFolder(url)
        }
    }

    /// Access to a folder through the grant that covers it, when it can be had without asking.
    func lease(for root: String) -> FolderLease? {
        guard let grant = bookmarks.grant(covering: root), let url = resolve(grant) else { return nil }
        return FolderLease(url: url)
    }

    /// Called by a session when the engine reports its project's id.
    func note(projectID: String, root: String) {
        bookmarks.note(projectID: projectID, for: root)
        saveBookmarks()
    }

    /// Called by a session when its last window closed.
    func sessionDidClose(_ session: ProjectSession) {
        guard !quitting else { return }
        sessions[FolderPath.standard(session.root.path(percentEncoded: false))] = nil
        stateDidChange()
    }

    // MARK: Links

    /// Opens a link from outside: a new tab, or the tab that already shows the same thing.
    func open(link: String) {
        pendingOpens += 1
        Task {
            defer { pendingOpens -= 1 }
            do {
                let parsed: ParsedLink = try await engine.call("link.parse", ["link": link])
                route(parsed.view)
            } catch {
                presentFailure("Couldn't open the link", error)
            }
        }
    }

    /// Sends a link's view to the project it names (`LINKS.md`, "Which project").
    func route(_ view: ViewSpec) {
        if view.view == "books" {
            openBooksWorkspace(linkedProjectRoot: view.options["in"]?.string)
            return
        }
        let openProjects = sessions.values.filter { !$0.isBooks }.map { OpenProjectRef(root: $0.root.path(percentEncoded: false), id: $0.info?.id) }
        let destination = LinkRouting.destination(
            for: view, open: openProjects, grants: bookmarks, frontmost: frontmostProject?.session.root.path(percentEncoded: false))
        let tabView = LinkRouting.viewInProject(view)
        // A link is the person asking to see it: the app comes forward with the link's tab key.
        NSApp.activate()
        switch destination {
        case .openProject(let root):
            sessions[root]?.show(tabView, fromLink: true)
            makeFrontTabKey()
        case .folder(let root, let grant):
            open(root: root, grant: grant, view: tabView)
            makeFrontTabKey()
        case .chooseFolder(let suggested):
            NSApp.activate()
            let named = suggested.map { "This link was made in “\(($0 as NSString).lastPathComponent)”. " } ?? ""
            chooseFolder(
                suggested: suggested, message: named + "Choose the project folder to open it in. Bomcad reads only the folders you open.",
                then: tabView)
        }
    }

    /// Makes the frontmost project tab key once the app has come forward, which it does after
    /// the tab was ordered front.
    private func makeFrontTabKey() {
        DispatchQueue.main.async {
            NSApp.orderedWindows.first { $0.windowController is ProjectWindowController }?.makeKeyAndOrderFront(nil)
        }
    }

    // MARK: Restoring tabs on relaunch

    private var savedStateURL: URL {
        URL.applicationSupportDirectory.appending(path: "Windows.json")
    }

    /// Launched with `-ephemeralWindows YES`, as the scripted pass of the app is: no tabs are
    /// restored at launch and none are saved for the next, and the folders it opens are not
    /// added to the recent projects.
    private let ephemeral = UserDefaults.standard.bool(forKey: "ephemeralWindows")

    /// Notes that tabs or windows changed, so their state is saved soon.
    func stateDidChange() {
        guard !quitting, !saveScheduled else { return }
        saveScheduled = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [self] in
            saveScheduled = false
            saveWindows()
        }
    }

    func prepareToQuit() {
        saveWindows()
        quitting = true
    }

    private func saveWindows() {
        guard !quitting, !ephemeral else { return }
        var groups: [SavedWindows.Group] = []
        var seen = Set<ObjectIdentifier>()
        for window in NSApp.orderedWindows {
            guard let controller = window.windowController as? ProjectWindowController else { continue }
            let tabWindows = window.tabbedWindows ?? [window]
            guard seen.insert(ObjectIdentifier(tabWindows.first ?? window)).inserted else { continue }
            let controllers = tabWindows.compactMap { $0.windowController as? ProjectWindowController }
            groups.append(
                SavedWindows.Group(
                    root: controller.session.root.path(percentEncoded: false),
                    isSample: controller.session.isSample,
                    frame: NSStringFromRect(window.frame),
                    selected: controllers.firstIndex { $0.window == window.tabGroup?.selectedWindow } ?? 0,
                    tabs: controllers.map(\.savedTab)))
        }
        do {
            try FileManager.default.createDirectory(at: savedStateURL.deletingLastPathComponent(), withIntermediateDirectories: true)
            try JSONEncoder().encode(SavedWindows(groups: groups.reversed())).write(to: savedStateURL, options: .atomic)
        } catch {
            Self.log.error("Couldn't save the open tabs: \(error.localizedDescription, privacy: .public)")
        }
    }

    /// Reopens the windows and tabs that were open when the app last quit, except those whose
    /// folder is gone.
    func restoreWindows() {
        guard !ephemeral, let data = try? Data(contentsOf: savedStateURL),
            let saved = try? JSONDecoder().decode(SavedWindows.self, from: data)
        else { return }
        for var group in saved.groups where !group.tabs.isEmpty {
            if Self.isBooksWorkspace(group.root) {
                booksSession()?.restore(group)
                continue
            }
            // Previous versions could put Books in a project tab and its history.
            // Restore the project at its last view and open its linked company separately.
            let recoverCompany = group.tabs.contains { $0.view?.view == "books" }
            for index in group.tabs.indices {
                group.tabs[index].history.back.removeAll { $0.view == "books" }
                group.tabs[index].history.forward.removeAll { $0.view == "books" }
                if group.tabs[index].view?.view == "books" {
                    group.tabs[index].view = group.tabs[index].history.back.popLast()
                }
            }
            defer { if recoverCompany { openBooksWorkspace(linkedProjectRoot: group.root) } }
            if group.isSample {
                pendingOpens += 1
                Task {
                    defer { pendingOpens -= 1 }
                    guard let sample = try? await engine.call("project.sample", as: SampleProject.self) else { return }
                    let session = open(root: URL(fileURLWithPath: sample.root, isDirectory: true), lease: nil, view: nil, isSample: true, show: false)
                    session.restore(group)
                }
                continue
            }
            let root = FolderPath.standard(group.root)
            guard FolderPath.isThere(root) else { continue }
            if let session = sessions[root] {
                session.restore(group)
                continue
            }
            let folder = URL(fileURLWithPath: root, isDirectory: true)
            guard let grant = bookmarks.grant(covering: root), let url = resolve(grant) else {
                let session = ProjectSession(root: folder, lease: nil, isSample: false, app: self)
                sessions[root] = session
                session.fail(Self.unavailable(folder))
                session.restore(group)
                continue
            }
            let lease = FolderLease(url: url)
            if openAsBooks(folder) {
                lease.end()
                continue
            }
            let session = open(root: folder, lease: lease, view: nil, show: false)
            session.restore(group)
        }
    }

    /// Why a project from the last launch cannot open now, in words for the person.
    static func unavailable(_ folder: URL) -> EngineError {
        let name = folder.lastPathComponent
        let path = (folder.path(percentEncoded: false) as NSString).abbreviatingWithTildeInPath
        if !FileManager.default.fileExists(atPath: folder.path(percentEncoded: false)) {
            return EngineError(
                code: "unreadable", message: "The folder “\(name)” is no longer at \(path).",
                hint: "It may have been moved, renamed or deleted. Choose it again to open this tab, or close the tab.")
        }
        return EngineError(
            code: "unreadable", message: "Bomcad can no longer read the folder “\(name)” at \(path).",
            hint: "Choose it again to open this tab, or close the tab.")
    }

    // MARK: Saved bookmarks

    private static func loadBookmarks() -> BookmarkStore {
        guard let data = UserDefaults.standard.data(forKey: bookmarksKey),
            let store = try? JSONDecoder().decode(BookmarkStore.self, from: data)
        else { return BookmarkStore() }
        return store
    }

    private func saveBookmarks() {
        guard !ephemeral else { return }
        if let data = try? JSONEncoder().encode(bookmarks) { UserDefaults.standard.set(data, forKey: Self.bookmarksKey) }
    }
}

/// The windows and tabs open when the app quit.
struct SavedWindows: Codable {
    var groups: [Group]

    struct Group: Codable {
        var root: String
        var isSample: Bool
        var frame: String
        var selected: Int
        var tabs: [Tab]
    }

    struct Tab: Codable {
        var view: ViewSpec?
        var history: TabModel.History
        var companyPath: String?
        var linkedProjectRoot: String?
        var section: String?
    }
}

/// Access to one granted folder: started when a project opens, stopped once when it closes.
final class FolderLease {
    let url: URL
    private var accessing: Bool

    init(url: URL) {
        self.url = url
        accessing = url.startAccessingSecurityScopedResource()
    }

    func end() {
        guard accessing else { return }
        url.stopAccessingSecurityScopedResource()
        accessing = false
    }
}

/// Shows that something the person asked for failed, and why.
func presentFailure(_ what: String, _ error: Error, in window: NSWindow? = nil) {
    let alert = NSAlert()
    alert.alertStyle = .warning
    alert.messageText = what
    alert.informativeText = describe(error)
    var host = window ?? NSApp.keyWindow ?? NSApp.mainWindow
    if host?.isVisible != true {
        WelcomeWindowController.shared.showWindow(nil)
        host = WelcomeWindowController.shared.window
    }
    if let host { alert.beginSheetModal(for: host) }
}

/// What went wrong, in words for the person.
func describe(_ error: Error) -> String {
    if let error = error as? EngineError { return error.description }
    return error.localizedDescription
}
