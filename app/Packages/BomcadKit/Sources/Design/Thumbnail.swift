import ImageIO
import SwiftUI

/// The studio every model is shown in: a soft gradient, brightest at the centre top.
public struct StageBackdrop: View {
    @Environment(\.colorScheme) private var scheme
    public init() {}

    public var body: some View {
        GeometryReader { proxy in
            EllipticalGradient(
                stops: [
                    .init(color: (scheme == .dark ? Palette.stageDarkTop : Palette.stageTop).color, location: 0),
                    .init(color: (scheme == .dark ? Palette.stageDarkMiddle : Palette.stageMiddle).color, location: 0.45),
                    .init(color: (scheme == .dark ? Palette.stageDarkEdge : Palette.stageEdge).color, location: 1),
                ],
                center: .top,
                startRadiusFraction: 0,
                endRadiusFraction: 1.1
            )
            .frame(width: proxy.size.width, height: proxy.size.height)
        }
        .accessibilityHidden(true)
    }
}

/// A picture of a model on the stage backdrop: 4:3, rounded, with a quiet placeholder until the
/// picture has been drawn.
public struct ThumbnailTile: View {
    private let path: String?
    private let version: Int
    private let cornerRadius: CGFloat
    private let label: String

    /// `path` is a PNG on disk, or nil while it is being drawn; a new `version` reads it again.
    /// `label` describes the picture to VoiceOver.
    public init(path: String?, version: Int = 0, label: String, cornerRadius: CGFloat = Radius.thumbnail) {
        self.path = path
        self.version = version
        self.label = label
        self.cornerRadius = cornerRadius
    }

    public var body: some View {
        StageBackdrop()
            .overlay {
                CachedImage(path: path, version: version) {
                    Image(systemName: "cube")
                        .font(.title2.weight(.light))
                        .foregroundStyle(Palette.stageInk)
                        .accessibilityLabel("Picture being drawn")
                }
                .padding(.horizontal, 3)
            }
            .aspectRatio(thumbnailAspectRatio, contentMode: .fit)
            .clipShape(.rect(cornerRadius: cornerRadius))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(path == nil ? "\(label), picture being drawn" : label)
            .accessibilityAddTraits(.isImage)
    }
}

/// A picture read from disk off the main thread and kept in memory; `placeholder` shows until
/// it is read, and when there is none.
public struct CachedImage<Placeholder: View>: View {
    private let path: String?
    private let version: Int
    private let placeholder: Placeholder
    @State private var image: CGImage?
    @Environment(\.displayScale) private var displayScale

    /// A new `version` reads the file at `path` again.
    public init(path: String?, version: Int = 0, @ViewBuilder placeholder: () -> Placeholder) {
        self.path = path
        self.version = version
        self.placeholder = placeholder()
        _image = State(initialValue: path.flatMap { ImageCache.shared.image(for: $0) })
    }

    public var body: some View {
        GeometryReader { proxy in
            let pixels = max(proxy.size.width, proxy.size.height) * displayScale
            let longSide = max(64, (pixels / 64).rounded(.up) * 64)
            Group {
                if let image {
                    Image(decorative: image, scale: displayScale)
                        .resizable()
                        .scaledToFit()
                } else {
                    placeholder
                }
            }
            .frame(width: proxy.size.width, height: proxy.size.height)
            .task(id: Key(path: path, version: version, pixels: longSide)) {
                guard let path else {
                    image = nil
                    return
                }
                let decoded = await ImageCache.shared.load(path, longSide: longSide)
                if !Task.isCancelled { image = decoded }
            }
        }
    }
}

private struct Key: Hashable {
    let path: String?
    let version: Int
    let pixels: CGFloat
}

/// Pictures already read from disk, by path.
@MainActor
public final class ImageCache {
    public static let shared = ImageCache()

    private final class Preview {
        let image: CGImage
        let requested: CGFloat

        init(_ image: CGImage, requested: CGFloat) {
            self.image = image
            self.requested = requested
        }
    }

    private let cache = NSCache<NSString, Preview>()

    init() {
        cache.countLimit = 600
        cache.totalCostLimit = 96 * 1024 * 1024
    }

    public func image(for path: String) -> CGImage? {
        cache.object(forKey: path as NSString)?.image
    }

    /// Reads the picture at `path`, scaled down so its long side is at most `longSide` pixels.
    public func load(_ path: String, longSide: CGFloat) async -> CGImage? {
        if let preview = cache.object(forKey: path as NSString), preview.requested >= longSide {
            return preview.image
        }
        let image = await Task.detached(priority: .utility) { () -> CGImage? in
            guard let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: path) as CFURL, nil) else { return nil }
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceShouldCacheImmediately: true,
                kCGImageSourceThumbnailMaxPixelSize: Int(longSide.rounded(.up)),
            ]
            return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
        }.value
        if let image, !Task.isCancelled {
            // A small row and a large tile can ask for the same file concurrently.
            if let larger = cache.object(forKey: path as NSString), larger.requested >= longSide {
                return larger.image
            }
            cache.setObject(Preview(image, requested: longSide), forKey: path as NSString, cost: image.bytesPerRow * image.height)
        }
        return image
    }

    /// Forgets the picture at `path`, so the next read sees the file as it is now.
    public func forget(_ path: String) {
        cache.removeObject(forKey: path as NSString)
    }

    /// Forgets every picture.
    public func forgetAll() {
        cache.removeAllObjects()
    }
}
