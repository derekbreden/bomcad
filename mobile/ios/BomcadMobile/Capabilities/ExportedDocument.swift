import Foundation
import SwiftUI
import UniformTypeIdentifiers
import BomcadMobileCore

/// A file safely downloaded from the configured Bomcad server or bridged from a same-origin Blob export.
/// Stored exclusively inside an isolated, per-session temporary directory that is wiped on disconnect/sign-out.
struct ExportedFileItem: Identifiable, Equatable, Hashable, Sendable {
    let id: UUID
    let filename: String
    let mimeType: String
    let byteCount: Int
    let localURL: URL
    let createdAt: Date

    var formattedSize: String {
        ByteCountFormatter.string(fromByteCount: Int64(byteCount), countStyle: .file)
    }

    var contentType: UTType {
        let ext = (filename as NSString).pathExtension
        if !ext.isEmpty, let byExt = UTType(filenameExtension: ext) {
            return byExt
        }
        if let byMime = UTType(mimeType: mimeType) {
            return byMime
        }
        return .data
    }

    var systemImage: String {
        let ext = (filename as NSString).pathExtension.lowercased()
        switch ext {
        case "pdf": return "doc.richtext"
        case "csv": return "tablecells"
        case "xml", "json": return "chevron.left.forwardslash.chevron.right"
        case "gz", "tgz", "zip": return "archivebox"
        case "mesh", "glb", "gltf", "stl", "step": return "cube"
        case "png", "jpg", "jpeg", "webp": return "photo"
        default: return "doc"
        }
    }
}

/// Wrapper used with SwiftUI's `.fileExporter` so users can save any export cleanly to iOS Files.
struct BomcadFileExportDocument: FileDocument {
    static var readableContentTypes: [UTType] { [.data] }

    let data: Data

    init(data: Data) {
        self.data = data
    }

    init(fileURL: URL) throws {
        self.data = try Data(contentsOf: fileURL)
    }

    init(configuration: ReadConfiguration) throws {
        self.data = configuration.file.regularFileContents ?? Data()
    }

    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: data)
    }
}

/// Manages an isolated sandbox directory for exported/downloaded files within one active server session.
@MainActor
final class SessionExportVault {
    private let sessionDirectory: URL

    init(sessionID: UUID = UUID()) {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("bomcad-session-exports", isDirectory: true)
            .appendingPathComponent(sessionID.uuidString, isDirectory: true)
        self.sessionDirectory = root
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    func store(data: Data, suggestedFilename: String, mimeType: String) throws -> ExportedFileItem {
        let safeName = WebNavigationPolicy.sanitizeFilename(suggestedFilename, mimeType: mimeType)
        let id = UUID()
        let itemDir = sessionDirectory.appendingPathComponent(id.uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: itemDir, withIntermediateDirectories: true)
        let destination = itemDir.appendingPathComponent(safeName, isDirectory: false)
        try data.write(to: destination, options: [.atomic, .completeFileProtection])
        return ExportedFileItem(
            id: id,
            filename: safeName,
            mimeType: mimeType,
            byteCount: data.count,
            localURL: destination,
            createdAt: Date()
        )
    }

    func destinationURL(forDownloadID id: UUID, suggestedFilename: String, mimeType: String?) throws -> (URL, String) {
        let safeName = WebNavigationPolicy.sanitizeFilename(suggestedFilename, mimeType: mimeType)
        let itemDir = sessionDirectory.appendingPathComponent(id.uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: itemDir, withIntermediateDirectories: true)
        return (itemDir.appendingPathComponent(safeName, isDirectory: false), safeName)
    }

    func removeItem(_ item: ExportedFileItem) {
        try? FileManager.default.removeItem(at: item.localURL.deletingLastPathComponent())
    }

    func clearAll() {
        try? FileManager.default.removeItem(at: sessionDirectory)
    }
}
