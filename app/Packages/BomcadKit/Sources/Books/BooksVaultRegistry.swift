import AppKit
import Engine
import Foundation

/// Persists private Books SQLite vault locations (kept separate from public Git CAD repos)
/// with read-write security-scoped bookmarks for the sandboxed Mac app.
@MainActor
public final class BooksVaultRegistry {
    public static let shared = BooksVaultRegistry()

    public struct SavedVault: Codable, Hashable, Identifiable, Sendable {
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

    private static let recentKey = "bomcad.books.recentVaults"
    private static let projectMapKey = "bomcad.books.projectVaultMap"

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// Default private directory inside the sandboxed app container (always writable, outside public Git repos).
    public static func defaultPrivateVaultsRoot() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL.temporaryDirectory
        let dir = base.appending(path: "Bomcad/PrivateBooksVaults", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        return dir
    }

    public func recentVaults() -> [SavedVault] {
        guard let data = defaults.data(forKey: Self.recentKey),
              let list = try? JSONDecoder().decode([SavedVault].self, from: data)
        else { return [] }
        return list.sorted { $0.lastOpened > $1.lastOpened }
    }

    public func linkedVaultPath(forProjectRoot root: String) -> String? {
        let key = FolderPath.standard(root)
        let map = defaults.dictionary(forKey: Self.projectMapKey) as? [String: String] ?? [:]
        guard let vaultPath = map[key] else { return nil }
        return ensureAccessible(path: vaultPath)
    }

    public func link(vaultPath: String, toProjectRoot root: String) {
        let key = FolderPath.standard(root)
        var map = defaults.dictionary(forKey: Self.projectMapKey) as? [String: String] ?? [:]
        map[key] = FolderPath.standard(vaultPath)
        defaults.set(map, forKey: Self.projectMapKey)
    }

    public func grantAccess(to url: URL) {
        let path = FolderPath.standard(url.path(percentEncoded: false))
        if activeLeases[path] == nil, url.startAccessingSecurityScopedResource() {
            activeLeases[path] = url
        }
    }

    public func record(vaultURL: URL, companyName: String, companyCode: String, currency: String) {
        let std = FolderPath.standard(vaultURL.path(percentEncoded: false))
        let previous = recentVaults()
        let granted = activeLeases[std] ?? vaultURL
        let bookmark = try? granted.bookmarkData(
            options: [.withSecurityScope],
            includingResourceValuesForKeys: nil,
            relativeTo: nil
        )
        var list = previous.filter { $0.path != std }
        list.insert(
            SavedVault(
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
        grantAccess(to: vaultURL)
    }

    /// Resolves any saved security-scoped bookmark for `path` so the sandboxed app keeps read-write access.
    public func ensureAccessible(path: String) -> String {
        let std = FolderPath.standard(path)
        if activeLeases[std] != nil { return std }
        if let saved = recentVaults().first(where: { $0.path == std }), let data = saved.bookmark {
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

    public static func chooseNewVaultFolder(suggestedName: String = "My-Books-Vault") -> URL? {
        let panel = NSSavePanel()
        panel.title = "Create Company Folder"
        panel.prompt = "Create Folder"
        panel.nameFieldStringValue = suggestedName
        panel.canCreateDirectories = true
        panel.directoryURL = defaultPrivateVaultsRoot()
        panel.message = "Choose a private folder for this company’s books."
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }

    public static func chooseExistingVaultFolder() -> URL? {
        let panel = NSOpenPanel()
        panel.title = "Open Company"
        panel.prompt = "Open Company"
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.directoryURL = defaultPrivateVaultsRoot()
        panel.message = "Choose the folder that holds this company’s books."
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }
}
