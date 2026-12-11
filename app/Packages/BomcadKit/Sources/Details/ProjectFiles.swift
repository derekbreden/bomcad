import AppKit
import Darwin
import Design
import Engine
import SwiftUI

/// Resolve each action against the selected project. A catalog entry never chooses an
/// application to launch. Only PDFs in the guide index and known text types open in Bomcad.
struct ProjectFile: Identifiable, Hashable, Sendable {
    let root: URL
    let url: URL
    var id: URL { url }
    var type: String { url.hasDirectoryPath ? "" : url.pathExtension.lowercased() }
    var isMarkdown: Bool { Self.markdown.contains(type) }

    static let markdown: Set<String> = ["md", "markdown"]
    static let text = markdown.union(["txt", "json", "rs", "csv", "toml", "yaml", "yml"])

    enum Problem: LocalizedError {
        case unavailable, outside, unreadable
        var errorDescription: String? {
            switch self {
            case .unavailable: "This file is missing or unavailable in the project folder."
            case .outside: "Choose a file inside the open project folder."
            case .unreadable: "Bomcad can preview UTF-8 text files up to 2 MB. You can still show this file in Finder."
            }
        }
    }

    /// Foundation can abbreviate /private/var to /var, which is itself a symlink.
    /// The final read rejects symlinks in every component, including this prefix.
    private static func physical(_ path: String) throws -> URL {
        guard !path.contains("\0"), let pointer = realpath(path, nil) else { throw Problem.unavailable }
        defer { free(pointer) }
        return URL(fileURLWithPath: String(cString: pointer))
    }

    init(root: String, path: String) throws {
        guard !path.isEmpty, !path.hasPrefix("/"), !path.contains("\\"), !path.contains("\0"),
              !path.split(separator: "/").contains("..") else { throw Problem.outside }
        let folder = try Self.physical(root)
        let requested = folder.appending(path: path, directoryHint: .notDirectory)
        let target = try Self.physical(requested.path)
        guard target.pathComponents.starts(with: folder.pathComponents),
              target.pathExtension.lowercased() == requested.pathExtension.lowercased() else { throw Problem.outside }
        guard (try? target.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true else { throw Problem.unavailable }
        self.root = folder
        self.url = target
    }

    private init(root: URL, directory: URL) {
        self.root = root
        self.url = directory
    }

    /// As in a repository browser, a leading slash starts at the project root.
    /// A directory opens its README when present, otherwise it can be shown in Finder.
    func linked(_ link: URL) throws -> Self {
        guard link.isFileURL, link.host?.isEmpty != false, !link.relativeString.hasPrefix("//") else { throw Problem.outside }
        let requested = link.relativeString.hasPrefix("/") ? root.appending(path: String(link.path.dropFirst())) : link.absoluteURL
        guard requested.pathComponents.starts(with: root.pathComponents), !requested.pathComponents.contains("..") else { throw Problem.outside }
        let target = try Self.physical(requested.path)
        guard target.pathComponents.starts(with: root.pathComponents), target.pathExtension.lowercased() == requested.pathExtension.lowercased() else { throw Problem.outside }
        let relative = target.pathComponents.dropFirst(root.pathComponents.count).joined(separator: "/")
        if target.hasDirectoryPath {
            let readme = relative.isEmpty ? "README.md" : relative + "/README.md"
            return (try? Self(root: root.path, path: readme)) ?? Self(root: root, directory: target)
        }
        return try Self(root: root.path, path: relative)
    }

    func read() throws -> String {
        guard Self.text.contains(type) else { throw Problem.unreadable }
        let fd = open(url.path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW_ANY | O_NONBLOCK)
        guard fd >= 0 else { throw Problem.unavailable }
        let handle = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        defer { try? handle.close() }
        var info = stat()
        guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG else { throw Problem.unavailable }
        let limit = 2_000_000
        guard info.st_size <= limit, let bytes = try handle.read(upToCount: limit + 1),
              bytes.count <= limit, !bytes.contains(0), let text = String(data: bytes, encoding: .utf8) else { throw Problem.unreadable }
        return text
    }

    @MainActor func reveal() {
        NSWorkspace.shared.activateFileViewerSelecting([url])
    }
}

struct ProjectFileButton: View {
    let tab: TabModel
    let title: String
    let path: String
    let guide: ViewSpec?
    let source: Bool
    @State private var preview: ProjectFile?
    @State private var message: String?
    @State private var hovering = false

    private var type: String { (path as NSString).pathExtension.lowercased() }
    private var canRead: Bool { !source && (ProjectFile.text.contains(type) || guide != nil && type == "pdf") }
    private var label: String {
        if source && type == "mesh" { return "3D model" }
        if source && !type.isEmpty { return "\(type.uppercased()) \(title.lowercased())" }
        if title.isEmpty || title == path { return (path as NSString).lastPathComponent }
        return title
    }

    var body: some View {
        HStack(spacing: 6) {
            Button { open(ClickIntent.current) } label: {
                HStack(spacing: 8) {
                    Image(systemName: source ? "doc" : type == "pdf" ? "doc.richtext" : "doc.text")
                        .font(.system(size: 13))
                        .frame(width: 16)
                    Text(label)
                        .font(.callout)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                    if !source && !type.isEmpty {
                        Text(type.uppercased()).font(.caption2.weight(.medium)).foregroundStyle(.secondary)
                    }
                    if !canRead {
                        ViewThatFits(in: .horizontal) {
                            Text("Show in Finder").font(.caption).fixedSize()
                            Image(systemName: "magnifyingglass").font(.callout)
                        }
                    }
                }
                .foregroundStyle(Palette.marine)
                .padding(.vertical, 5)
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .onMiddleClick { open(.openTab) }
            .accessibilityLabel(canRead ? "Open \(label)" : "Show \(label) in Finder")
            .help(canRead ? "Open \(label)" : "Show \((path as NSString).lastPathComponent) in Finder")
            if canRead {
                Button { reveal() } label: {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 12, weight: .medium))
                        .frame(width: 21, height: 22)
                        .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .foregroundStyle(.secondary)
                .accessibilityLabel("Show \(label) in Finder")
                .help("Show in Finder")
            }
        }
        .background {
            if hovering { RoundedRectangle(cornerRadius: 6).fill(Palette.marine.opacity(0.09)).padding(.horizontal, -5) }
        }
        .onHover { hovering = $0 }
        .contextMenu {
            if canRead { Button("Open") { open(.show) } }
            if let guide, canRead {
                Button("Open in New Tab") { open(.openTab) }
                Button("Copy Link") { tab.copyLink(guide) }
            }
            Button("Show in Finder") { reveal() }
        }
        .sheet(item: $preview) { file in DocumentReader(first: file, title: label) }
        .alert("Can’t open \(label)", isPresented: .init(get: { message != nil }, set: { if !$0 { message = nil } })) {
            Button("OK") {}
        } message: { Text(message ?? "") }
    }

    private func open(_ intent: ClickIntent) {
        do {
            let file = try ProjectFile(root: tab.project.root, path: path)
            if canRead, let guide, guide.view == "guide", guide.name == path, file.type == "pdf" {
                switch intent {
                case .show: tab.show(guide)
                case .openTab: tab.openTab(guide)
                }
            } else if canRead, ProjectFile.text.contains(file.type) {
                preview = file
            } else {
                file.reveal()
            }
        } catch { message = error.localizedDescription }
    }

    private func reveal() {
        do { try ProjectFile(root: tab.project.root, path: path).reveal() }
        catch { message = error.localizedDescription }
    }
}
