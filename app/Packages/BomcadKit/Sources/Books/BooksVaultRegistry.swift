import AppKit
import Engine
import Foundation
import UniformTypeIdentifiers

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
    private static let ownerActorKey = "bomcad.books.ownerActor"

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    public var ownerActor: String {
        get {
            let saved = defaults.string(forKey: Self.ownerActorKey)?.trimmingCharacters(in: .whitespacesAndNewlines)
            if let saved, !saved.isEmpty { return saved }
            let fullName = NSFullUserName().trimmingCharacters(in: .whitespacesAndNewlines)
            return fullName.isEmpty ? "Owner" : fullName
        }
        set {
            let clean = newValue.trimmingCharacters(in: .whitespacesAndNewlines)
            defaults.set(clean.isEmpty ? "Owner" : clean, forKey: Self.ownerActorKey)
        }
    }

    /// Default private directory inside the sandboxed app container (always writable, outside public Git repos).
    public static func defaultPrivateVaultsRoot() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL.temporaryDirectory
        let dir = base.appending(path: "Bomcad/PrivateBooksVaults", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        return dir
    }

    /// Returns true if `path` lies inside a Git checkout (so we warn before storing private books there).
    public static func isInsideGitRepository(_ path: String) -> Bool {
        var current = URL(fileURLWithPath: FolderPath.standard(path), isDirectory: true)
        let fm = FileManager.default
        for _ in 0..<32 {
            let gitEntry = current.appending(path: ".git")
            if fm.fileExists(atPath: gitEntry.path(percentEncoded: false)) {
                return true
            }
            let parent = current.deletingLastPathComponent()
            if parent.path == current.path { break }
            current = parent
        }
        return false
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

    public func unlinkProjectRoot(_ root: String) {
        let key = FolderPath.standard(root)
        var map = defaults.dictionary(forKey: Self.projectMapKey) as? [String: String] ?? [:]
        map.removeValue(forKey: key)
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

    // MARK: - Native macOS Panels (Zero Terminal Required)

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

    public static func chooseStatementFile() -> URL? {
        let panel = NSOpenPanel()
        panel.title = "Import Bank or Card Statement"
        panel.prompt = "Import"
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = [
            .commaSeparatedText,
            .json,
            .plainText,
            UTType(filenameExtension: "ofx") ?? .data,
            UTType(filenameExtension: "qfx") ?? .data,
        ]
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }

    public static func chooseReceiptFile() -> URL? {
        let panel = NSOpenPanel()
        panel.title = "Attach Receipt or Vendor Document"
        panel.prompt = "Attach"
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = [.pdf, .png, .jpeg, .plainText, .json]
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }

    public static func chooseBackupArchiveToRestore() -> URL? {
        let panel = NSOpenPanel()
        panel.title = "Choose Vault Backup (.tar.gz)"
        panel.prompt = "Select Backup"
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = [
            UTType(filenameExtension: "gz") ?? .gzip,
            .data,
        ]
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }

    public static func chooseSaveFile(title: String, defaultName: String, contentType: UTType = .data) -> URL? {
        let panel = NSSavePanel()
        panel.title = title
        panel.nameFieldStringValue = defaultName
        panel.canCreateDirectories = true
        panel.allowedContentTypes = [contentType]
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }
}
