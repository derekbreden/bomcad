import CoreGraphics
import QuickLookThumbnailing

/// Finder's icon for a model or a sliced print: the model as the parts list draws it, or the
/// slicer's plate picture, at exactly the pixels Finder asks for.
final class ThumbnailProvider: QLThumbnailProvider {
    override func provideThumbnail(for request: QLFileThumbnailRequest, _ handler: @escaping (QLThumbnailReply?, Error?) -> Void) {
        let size = request.maximumSize
        let width = Int((size.width * request.scale).rounded())
        let height = Int((size.height * request.scale).rounded())
        do {
            let image = try FilePicture.image(of: request.fileURL, width: width, height: height)
            handler(
                QLThumbnailReply(contextSize: size) { context in
                    // The context may or may not be scaled to points; its clip is the whole picture.
                    context.interpolationQuality = .none
                    context.draw(image, in: context.boundingBoxOfClipPath)
                    return true
                }, nil)
        } catch {
            handler(nil, error)
        }
    }
}
