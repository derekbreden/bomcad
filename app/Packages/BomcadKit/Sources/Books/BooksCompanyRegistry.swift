import AppKit
import Engine
import Foundation

/// The company folders the person has opened in Books, the company each project is linked to,
/// and the read-write security-scoped bookmarks that let the sandboxed Mac app reopen them.
@MainActor
public final class BooksCompanyRegistry {
    public static let shared = BooksCompanyRegistry()

    public struct SavedCompany: Codable, Hashable, Identifiable, Sendable {
        public let path: String
        public var companyName: String
        public var companyCode: String
        public var currency: String
        public var bookmark: Data?
        public var lastOpened: Date

        public var id: String { path }

        public init(
            path: String,
            companyName: String,
            companyCode: String,
            currency: String = "USD",
            bookmark: Data? = nil,
            lastOpened: Date = Date()
        ) {
            self.path = FolderPath.standard(path)
            self.companyName = companyName
            self.companyCode = companyCode
            self.currency = currency
            self.bookmark = bookmark
            self.lastOpened = lastOpened
        }
    }

    private let defaults: UserDefaults
    private var activeLeases: [String: URL] = [:]

    /// The saved companies and project links live under these keys. Renaming a key forgets them,
    /// bookmarks included.
    private static let recentKey = "bomcad.books.recentVaults"
    private static let projectMapKey = "bomcad.books.projectVaultMap"

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// Where the folder panels start: a private folder in the app's container, always writable and
    /// outside any Git checkout.
    private static func companiesFolder() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL.temporaryDirectory
        let dir = base.appending(path: "Bomcad/Companies", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        return dir
    }

    public func recentCompanies() -> [SavedCompany] {
        guard let data = defaults.data(forKey: Self.recentKey),
              let list = try? JSONDecoder().decode([SavedCompany].self, from: data)
        else { return [] }
        return list.sorted { $0.lastOpened > $1.lastOpened }
    }

    public func linkedCompanyPath(forProjectRoot root: String) -> String? {
        let key = FolderPath.standard(root)
        let map = defaults.dictionary(forKey: Self.projectMapKey) as? [String: String] ?? [:]
        guard let companyPath = map[key] else { return nil }
        return ensureAccessible(path: companyPath)
    }

    public func link(companyPath: String, toProjectRoot root: String) {
        let key = FolderPath.standard(root)
        var map = defaults.dictionary(forKey: Self.projectMapKey) as? [String: String] ?? [:]
        map[key] = FolderPath.standard(companyPath)
        defaults.set(map, forKey: Self.projectMapKey)
    }

    public func grantAccess(to url: URL) {
        let path = FolderPath.standard(url.path(percentEncoded: false))
        if activeLeases[path] == nil, url.startAccessingSecurityScopedResource() {
            activeLeases[path] = url
        }
    }

    public func record(folder: URL, companyName: String, companyCode: String, currency: String) {
        let std = FolderPath.standard(folder.path(percentEncoded: false))
        let previous = recentCompanies()
        let granted = activeLeases[std] ?? folder
        let bookmark = try? granted.bookmarkData(
            options: [.withSecurityScope],
            includingResourceValuesForKeys: nil,
            relativeTo: nil
        )
        var list = previous.filter { $0.path != std }
        list.insert(
            SavedCompany(
                path: std,
                companyName: companyName,
                companyCode: companyCode,
                currency: currency,
                bookmark: bookmark ?? previous.first(where: { $0.path == std })?.bookmark,
                lastOpened: Date()
            ),
            at: 0
        )
        if list.count > 20 { list = Array(list.prefix(20)) }
        if let data = try? JSONEncoder().encode(list) {
            defaults.set(data, forKey: Self.recentKey)
        }
        grantAccess(to: folder)
    }

    /// Resolves any saved security-scoped bookmark for `path` so the sandboxed app keeps read-write access.
    public func ensureAccessible(path: String) -> String {
        let std = FolderPath.standard(path)
        if activeLeases[std] != nil { return std }
        if let saved = recentCompanies().first(where: { $0.path == std }), let data = saved.bookmark {
            var stale = false
            if let url = try? URL(
                resolvingBookmarkData: data,
                options: [.withSecurityScope, .withoutUI],
                relativeTo: nil,
                bookmarkDataIsStale: &stale
            ) {
                if url.startAccessingSecurityScopedResource() {
                    activeLeases[std] = url
                }
                return FolderPath.standard(url.path(percentEncoded: false))
            }
        }
        return std
    }

    // MARK: - Folder panels

    public static func chooseNewCompanyFolder(named name: String) -> URL? {
        let panel = NSSavePanel()
        panel.title = "Create Company Folder"
        panel.prompt = "Create Folder"
        panel.nameFieldStringValue = name
        panel.canCreateDirectories = true
        panel.directoryURL = companiesFolder()
        panel.message = "Choose a private folder for this company’s books."
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }

    public static func chooseCompanyFolder() -> URL? {
        let panel = NSOpenPanel()
        panel.title = "Open Company"
        panel.prompt = "Open Company"
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.directoryURL = companiesFolder()
        panel.message = "Choose the folder that holds this company’s books."
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }
}
