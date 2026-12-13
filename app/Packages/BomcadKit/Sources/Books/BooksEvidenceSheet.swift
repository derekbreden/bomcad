import AppKit
import Design
import Foundation
import PDFKit
import SwiftUI
import UniformTypeIdentifiers

/// Owner-chosen evidence payload: never auto-opened; displayed or saved strictly on explicit owner action.
public struct BooksEvidenceItem: Identifiable, Sendable {
    public let id: String
    public let title: String
    public let subtitle: String?
    public let filename: String
    public let contentType: String
    public let data: Data
    public let sha256: String?
    public let sourcePath: String?

    public init(
        id: String = UUID().uuidString,
        title: String,
        subtitle: String? = nil,
        filename: String,
        contentType: String,
        data: Data,
        sha256: String? = nil,
        sourcePath: String? = nil
    ) {
        self.id = id
        self.title = title
        self.subtitle = subtitle
        self.filename = filename
        self.contentType = contentType
        self.data = data
        self.sha256 = sha256
        self.sourcePath = sourcePath
    }

    public var isPDF: Bool {
        contentType.lowercased().contains("pdf") || filename.lowercased().hasSuffix(".pdf")
            || data.starts(with: Data("%PDF".utf8))
    }

    public var isImage: Bool {
        contentType.lowercased().hasPrefix("image/")
            || ["png", "jpg", "jpeg", "webp", "tiff"].contains((filename as NSString).pathExtension.lowercased())
    }

    public var utf8Text: String? {
        guard !isPDF && !isImage else { return nil }
        return String(data: data, encoding: .utf8)
    }
}

public struct BooksEvidenceSheet: View {
    public let item: BooksEvidenceItem
    @Environment(\.dismiss) private var dismiss
    @State private var statusMessage: String?

    public init(item: BooksEvidenceItem) {
        self.item = item
    }

    public var body: some View {
        VStack(spacing: 0) {
            HStack(alignment: .center, spacing: 12) {
                Image(systemName: item.isPDF ? "doc.richtext" : (item.isImage ? "photo" : "doc.text"))
                    .font(.title2)
                    .foregroundStyle(Palette.marine)
                VStack(alignment: .leading, spacing: 2) {
                    Text(item.title)
                        .font(.headline)
                        .lineLimit(1)
                    HStack(spacing: 8) {
                        Text(item.filename)
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                        Text(ByteCountFormatter.string(fromByteCount: Int64(item.data.count), countStyle: .file))
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.secondary)
                        if let sha = item.sha256, !sha.isEmpty {
                            Text("SHA-256 \(sha.prefix(12))…")
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                        }
                    }
                    if let subtitle = item.subtitle, !subtitle.isEmpty {
                        Text(subtitle)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                Spacer()
                Button("Save Copy…") { saveCopy() }
                Button("Open Externally") { openExternally() }
                if let sourcePath = item.sourcePath, FileManager.default.fileExists(atPath: sourcePath) {
                    Button("Reveal in Finder") {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: sourcePath)])
                    }
                }
                Button("Done") { dismiss() }
                    .keyboardShortcut(.cancelAction)
            }
            .padding(16)

            if let statusMessage {
                HStack {
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(Palette.pass)
                    Text(statusMessage).font(.caption)
                    Spacer()
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 8)
            }

            Divider()

            Group {
                if item.isPDF, let doc = PDFDocument(data: item.data) {
                    BooksPDFKitView(document: doc)
                } else if item.isImage, let nsImage = NSImage(data: item.data) {
                    ScrollView([.horizontal, .vertical]) {
                        Image(nsImage: nsImage)
                            .resizable()
                            .scaledToFit()
                            .padding(20)
                    }
                } else if let text = item.utf8Text {
                    ScrollView {
                        Text(text)
                            .font(.system(.callout, design: .monospaced))
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(16)
                    }
                } else {
                    EmptyState(
                        "Binary evidence (\(ByteCountFormatter.string(fromByteCount: Int64(item.data.count), countStyle: .file)))",
                        systemImage: "doc.zipper",
                        message: "Use Save Copy… or Open Externally to inspect this attachment."
                    )
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(minWidth: 680, minHeight: 500)
    }

    private func saveCopy() {
        let ext = (item.filename as NSString).pathExtension
        let utType = UTType(filenameExtension: ext) ?? .data
        guard let dest = BooksVaultRegistry.chooseSaveFile(title: "Save Evidence Copy", defaultName: item.filename, contentType: utType) else { return }
        do {
            try item.data.write(to: dest, options: .atomic)
            statusMessage = "Saved copy to \(dest.lastPathComponent)"
        } catch {
            statusMessage = "Couldn't save copy: \(error.localizedDescription)"
        }
    }

    private func openExternally() {
        let dir = FileManager.default.temporaryDirectory.appending(path: "bomcad-books-evidence", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        let safeName = item.filename.replacingOccurrences(of: "/", with: "_")
        let tempURL = dir.appending(path: safeName)
        do {
            try item.data.write(to: tempURL, options: .atomic)
            NSWorkspace.shared.open(tempURL)
            statusMessage = "Opened \(safeName) in default macOS viewer"
        } catch {
            statusMessage = "Couldn't open externally: \(error.localizedDescription)"
        }
    }
}

private struct BooksPDFKitView: NSViewRepresentable {
    let document: PDFDocument

    func makeNSView(context: Context) -> PDFView {
        let view = PDFView()
        view.autoScales = true
        view.displayMode = .singlePageContinuous
        view.displaysPageBreaks = true
        view.document = document
        return view
    }

    func updateNSView(_ nsView: PDFView, context: Context) {
        if nsView.document !== document {
            nsView.document = document
        }
    }
}
