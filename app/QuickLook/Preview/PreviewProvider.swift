import AppKit
import CoreText
import QuickLookUI

/// The spacebar view of a model or a sliced print: the thumbnail's picture, larger, with one line
/// of facts beneath it (solid count and size for a model; layers, time and filament for a print).
final class PreviewProvider: QLPreviewProvider, QLPreviewingController {
    func providePreview(for request: QLFilePreviewRequest) async throws -> QLPreviewReply {
        let file = request.fileURL
        let page = try await Task.detached(priority: .userInitiated) { try PreviewPage(of: file) }.value
        let reply = QLPreviewReply(contextSize: page.size, isBitmap: true) { context, _ in page.draw(in: context) }
        reply.title = file.lastPathComponent
        return reply
    }
}

/// The preview as drawn: the picture, and the facts centred in a band beneath it.
struct PreviewPage: Sendable {
    /// The picture's size in points; it is drawn at twice that in pixels.
    static let picture = CGSize(width: 800, height: 600)
    static let pixelsPerPoint = 2
    /// The band beneath the picture that holds the facts.
    static let caption: CGFloat = 36

    let image: CGImage
    let facts: String

    init(of file: URL) throws {
        image = try FilePicture.image(
            of: file, width: Int(Self.picture.width) * Self.pixelsPerPoint, height: Int(Self.picture.height) * Self.pixelsPerPoint)
        facts = FilePicture.facts(of: file)
    }

    var size: CGSize {
        CGSize(width: Self.picture.width, height: Self.picture.height + (facts.isEmpty ? 0 : Self.caption))
    }

    /// Draws into a context `size` points large, origin at the bottom left.
    func draw(in context: CGContext) {
        context.interpolationQuality = .high
        context.draw(image, in: CGRect(x: 0, y: size.height - Self.picture.height, width: Self.picture.width, height: Self.picture.height))
        guard !facts.isEmpty else { return }
        // A grey that reads on a light or a dark panel.
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 14, weight: .medium),
            .foregroundColor: NSColor(srgbRed: 0.55, green: 0.57, blue: 0.60, alpha: 1),
        ]
        let line = CTLineCreateWithAttributedString(NSAttributedString(string: facts, attributes: attributes))
        let bounds = CTLineGetBoundsWithOptions(line, .useOpticalBounds)
        context.textPosition = CGPoint(x: ((size.width - bounds.width) / 2).rounded(), y: ((Self.caption - bounds.height) / 2 - bounds.minY).rounded())
        CTLineDraw(line, context)
    }
}
