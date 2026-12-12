import AppKit
import CryptoKit
import PDFKit
import SwiftUI

/// The first pages of PDFs, drawn with PDFKit off the main thread and kept in memory and in the
/// caches folder, by the file, its time and the size drawn.
public actor CoverStore {
    public static let shared = CoverStore()
    private let memory = NSCache<NSString, CGImage>()
    private let folder = URL.cachesDirectory.appending(path: "bomcad/covers", directoryHint: .isDirectory)
    private var drawing = 0
    private var waiting: [CheckedContinuation<Void, Never>] = []
    private static let drawnAtOnce = 2

    init() {
        memory.countLimit = 200
    }

    /// The first page of the PDF at `path`, its long side `pixels` across.
    public func cover(of path: String, modified: Double?, pixels: Int) async -> CGImage? {
        let key = Self.key(path, modified, pixels)
        if let image = memory.object(forKey: key as NSString) { return image }
        let file = folder.appending(path: key + ".png")
        if let image = Self.read(file) {
            memory.setObject(image, forKey: key as NSString)
            return image
        }
        await enter()
        defer { leave() }
        // A tile scrolled away while it waited lets the ones on screen now go first.
        if Task.isCancelled { return nil }
        let image = await Task.detached(priority: .utility) { Self.draw(path, pixels: pixels) }.value
        guard let image else { return nil }
        memory.setObject(image, forKey: key as NSString)
        Self.write(image, to: file)
        return image
    }

    private func enter() async {
        if drawing < Self.drawnAtOnce {
            drawing += 1
            return
        }
        await withCheckedContinuation { waiting.append($0) }
    }

    /// The cover asked for last is drawn next: on a long shelf, the tiles on screen now.
    private func leave() {
        if waiting.isEmpty {
            drawing -= 1
        } else {
            waiting.removeLast().resume()
        }
    }

    private static func key(_ path: String, _ modified: Double?, _ pixels: Int) -> String {
        let text = "\(path)|\(modified ?? 0)|\(pixels)"
        return SHA256.hash(data: Data(text.utf8)).prefix(12).map { String(format: "%02x", $0) }.joined()
    }

    private static func draw(_ path: String, pixels: Int) -> CGImage? {
        guard let document = PDFDocument(url: URL(fileURLWithPath: path)), let page = document.page(at: 0) else { return nil }
        let bounds = page.bounds(for: .cropBox)
        guard bounds.width > 0, bounds.height > 0 else { return nil }
        let scale = CGFloat(pixels) / max(bounds.width, bounds.height)
        let size = NSSize(width: (bounds.width * scale).rounded(), height: (bounds.height * scale).rounded())
        return page.thumbnail(of: size, for: .cropBox).cgImage(forProposedRect: nil, context: nil, hints: nil)
    }

    private static func read(_ file: URL) -> CGImage? {
        guard let source = CGImageSourceCreateWithURL(file as CFURL, nil) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    private static func write(_ image: CGImage, to file: URL) {
        try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        guard let destination = CGImageDestinationCreateWithURL(file as CFURL, "public.png" as CFString, 1, nil) else { return }
        CGImageDestinationAddImage(destination, image, nil)
        CGImageDestinationFinalize(destination)
    }
}

/// A guide's first page, with a quiet placeholder until it is drawn.
public struct Cover: View {
    let guide: GuidesList.Guide
    @State private var image: CGImage?
    @Environment(\.displayScale) private var displayScale

    public init(guide: GuidesList.Guide) {
        self.guide = guide
    }

    public var body: some View {
        ZStack {
            Rectangle().fill(.fill.quaternary)
            if let image {
                Image(decorative: image, scale: displayScale)
                    .resizable()
                    .scaledToFit()
                    .shadow(color: .black.opacity(0.18), radius: 2, y: 1)
                    .padding(Spacing.m)
            } else {
                Image(systemName: "doc.text")
                    .font(.largeTitle.weight(.light))
                    .foregroundStyle(.tertiary)
            }
        }
        .aspectRatio(1, contentMode: .fit)
        .clipShape(.rect(cornerRadius: Radius.thumbnail))
        .task(id: guide) {
            image = await CoverStore.shared.cover(of: guide.path, modified: guide.modified, pixels: Int(200 * displayScale))
        }
        .accessibilityHidden(true)
    }
}
