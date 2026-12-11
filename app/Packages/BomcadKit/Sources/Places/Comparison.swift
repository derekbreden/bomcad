import AppKit
import Design
import ImageIO
import SwiftUI

/// A before and after pair, compared by a wipe, side by side, or by flipping between them.
/// Pictures are never shown larger than their own size: their pixels at their resolution, a
/// pixel to a point when the file states none, as Preview shows them at actual size.
struct Comparison: View {
    let pair: PicturePair
    let mode: CompareMode
    /// The tallest the pictures may be shown, so a pair fits in the window.
    var maxHeight: CGFloat = .infinity
    @Binding var showingAfter: Bool
    @State private var wipe: CGFloat = 0.5
    @State private var before: LoadedPicture?
    @State private var after: LoadedPicture?

    var body: some View {
        Group {
            if let natural = (after ?? before)?.size {
                let size = fitted(natural)
                switch (pair.before, pair.after, mode) {
                case (_?, _?, .wipe): wipeView(size)
                case (_?, _?, .sideBySide): sideBySide(size)
                case (_?, _?, .flip): flip(size)
                case (_?, nil, _): single(before, size, label: "Before only")
                default: single(after, size, label: "After only")
                }
            } else {
                Rectangle()
                    .fill(.fill.quaternary)
                    .aspectRatio(thumbnailAspectRatio, contentMode: .fit)
                    .frame(maxWidth: 800)
                    .overlay { ProgressView("Reading the pictures") }
            }
        }
        .task(id: pair) {
            async let first = PictureStore.shared.load(pair.before)
            async let second = PictureStore.shared.load(pair.after)
            (before, after) = await (first, second)
        }
    }

    /// The picture's own size, scaled down to fit `maxHeight`.
    private func fitted(_ size: CGSize) -> CGSize {
        guard size.height > maxHeight, size.height > 0 else { return size }
        let scale = maxHeight / size.height
        return CGSize(width: size.width * scale, height: maxHeight)
    }

    private func image(_ picture: LoadedPicture?) -> some View {
        Group {
            if let picture {
                Image(decorative: picture.image, scale: 1).resizable().interpolation(.high)
            } else {
                Rectangle().fill(.fill.quaternary)
            }
        }
    }

    private func wipeView(_ size: CGSize) -> some View {
        GeometryReader { proxy in
            let x = proxy.size.width * wipe
            ZStack(alignment: .topLeading) {
                image(after)
                image(before)
                    .mask(alignment: .leading) { Rectangle().frame(width: x) }
                Rectangle()
                    .fill(.white)
                    .frame(width: 2)
                    .shadow(radius: 1)
                    .offset(x: x - 1)
                Image(systemName: "arrow.left.and.right")
                    .font(.callout.weight(.semibold))
                    .padding(Spacing.s)
                    .glassEffect(.regular, in: .circle)
                    .position(x: x, y: proxy.size.height / 2)
                    .accessibilityHidden(true)
                SideLabel(text: "Before")
                    .padding(Spacing.s)
                SideLabel(text: "After")
                    .padding(Spacing.s)
                    .frame(maxWidth: .infinity, alignment: .trailing)
            }
            .contentShape(.rect)
            .gesture(
                DragGesture(minimumDistance: 0).onChanged { drag in
                    wipe = min(max(drag.location.x / max(proxy.size.width, 1), 0), 1)
                }
            )
            .onContinuousHover { phase in
                if case .active = phase { NSCursor.resizeLeftRight.set() } else { NSCursor.arrow.set() }
            }
        }
        .aspectRatio(size, contentMode: .fit)
        .frame(maxWidth: size.width)
        .clipShape(.rect(cornerRadius: Radius.thumbnail))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Wipe between before and after")
        .accessibilityValue("\(Int((wipe * 100).rounded())) percent before")
        .accessibilityAdjustableAction { direction in
            switch direction {
            case .increment: wipe = min(wipe + 0.1, 1)
            case .decrement: wipe = max(wipe - 0.1, 0)
            @unknown default: break
            }
        }
    }

    private func sideBySide(_ size: CGSize) -> some View {
        HStack(alignment: .top, spacing: Spacing.m) {
            ForEach([("Before", before), ("After", after)], id: \.0) { label, picture in
                VStack(alignment: .leading, spacing: Spacing.xs) {
                    image(picture)
                        .aspectRatio(size, contentMode: .fit)
                        .frame(maxWidth: size.width)
                        .clipShape(.rect(cornerRadius: Radius.thumbnail))
                        .accessibilityLabel(label)
                        .accessibilityAddTraits(.isImage)
                    Text(label)
                        .foregroundStyle(.secondary)
                        .accessibilityHidden(true)
                }
            }
        }
    }

    private func flip(_ size: CGSize) -> some View {
        image(showingAfter ? after : before)
            .aspectRatio(size, contentMode: .fit)
            .frame(maxWidth: size.width)
            .overlay(alignment: .topLeading) {
                SideLabel(text: showingAfter ? "After" : "Before")
                    .padding(Spacing.s)
            }
            .clipShape(.rect(cornerRadius: Radius.thumbnail))
            .contentShape(.rect)
            .onTapGesture { showingAfter.toggle() }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(showingAfter ? "After" : "Before")
            .accessibilityAddTraits([.isImage, .isButton])
            .accessibilityHint("Flips to the other picture")
            .accessibilityAction { showingAfter.toggle() }
            .help("Click or press Space to flip")
    }

    private func single(_ picture: LoadedPicture?, _ size: CGSize, label: String) -> some View {
        image(picture)
            .aspectRatio(size, contentMode: .fit)
            .frame(maxWidth: size.width)
            .overlay(alignment: .topLeading) {
                SideLabel(text: label).padding(Spacing.s)
            }
            .clipShape(.rect(cornerRadius: Radius.thumbnail))
            .accessibilityLabel(label)
    }
}

/// "Before" or "After" over a picture, on glass.
private struct SideLabel: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.callout.weight(.medium))
            .padding(.horizontal, Spacing.s)
            .padding(.vertical, Spacing.xxs)
            .glassEffect(.regular, in: .capsule)
            .accessibilityHidden(true)
    }
}

/// A picture read whole, with its size in points.
struct LoadedPicture: @unchecked Sendable {
    let image: CGImage
    /// Dots per inch, as the file states; 72 when it states none.
    let dpi: CGFloat

    var size: CGSize {
        let points = 72 / max(dpi, 1)
        return CGSize(width: CGFloat(image.width) * points, height: CGFloat(image.height) * points)
    }
}

/// Change pictures read whole, off the main thread, and kept while memory allows.
final class PictureStore: @unchecked Sendable {
    static let shared = PictureStore()
    private let cache = NSCache<NSString, Entry>()

    private final class Entry {
        let picture: LoadedPicture
        init(_ picture: LoadedPicture) { self.picture = picture }
    }

    init() {
        cache.countLimit = 24
    }

    func load(_ path: String?) async -> LoadedPicture? {
        guard let path else { return nil }
        if let entry = cache.object(forKey: path as NSString) { return entry.picture }
        let picture = await Task.detached(priority: .userInitiated) { () -> LoadedPicture? in
            guard let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: path) as CFURL, nil),
                let image = CGImageSourceCreateImageAtIndex(source, 0, [kCGImageSourceShouldCacheImmediately: true] as CFDictionary)
            else { return nil }
            let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
            let dpi = (properties?[kCGImagePropertyDPIWidth] as? NSNumber).map { CGFloat($0.doubleValue) } ?? 72
            return LoadedPicture(image: image, dpi: dpi)
        }.value
        guard let picture else { return nil }
        cache.setObject(Entry(picture), forKey: path as NSString)
        return picture
    }
}
