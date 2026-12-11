import AppKit
import BomcadFFI
import Foundation
import QuickLookThumbnailing

/// Finder Quick Look thumbnail extension for BOMCAD 3D CAD & manufacturing files.
/// Renders `.step.mesh`, `.stl`, `.obj`, `.glb`, `.3mf`, and `.step` files via `libbomcad_ffi.a`.
nonisolated final class ThumbnailProvider: QLThumbnailProvider {
    private enum ThumbnailError: LocalizedError {
        case invalidFileURL
        case unreadableFile(String)

        var errorDescription: String? {
            switch self {
            case .invalidFileURL:
                return "BOMCAD thumbnail request did not contain a local file URL."
            case .unreadableFile(let path):
                return "BOMCAD could not read file at \(path)."
            }
        }
    }

    nonisolated override func provideThumbnail(
        for request: QLFileThumbnailRequest,
        _ handler: @escaping (QLThumbnailReply?, Error?) -> Void
    ) {
        let fileURL = request.fileURL
        guard fileURL.isFileURL else {
            handler(nil, ThumbnailError.invalidFileURL)
            return
        }

        let accessing = fileURL.startAccessingSecurityScopedResource()
        defer {
            if accessing {
                fileURL.stopAccessingSecurityScopedResource()
            }
        }

        let filePath = fileURL.path
        guard FileManager.default.isReadableFile(atPath: filePath) else {
            handler(nil, ThumbnailError.unreadableFile(filePath))
            return
        }

        let contextSize = Self.resolvedContextSize(for: request)
        let scale = max(request.scale, 1.0)
        let pixelWidth = UInt32(max(64, min(1024, Int((contextSize.width * scale).rounded()))))
        let pixelHeight = UInt32(max(64, min(1024, Int((contextSize.height * scale).rounded()))))
        let badge = Self.extensionBadge(for: fileURL)

        let pngData = Self.renderQuickLookPNG(
            filePath: filePath,
            width: pixelWidth,
            height: pixelHeight
        )

        if let pngData, Self.isValidPNG(pngData) {
            let reply = QLThumbnailReply(contextSize: contextSize) {
                guard let image = NSImage(data: pngData) else {
                    return false
                }
                return Self.drawRenderedImage(image, into: contextSize)
            }
            reply.extensionBadge = badge
            handler(reply, nil)
            return
        }

        // Graceful vector fallback (e.g., raw untessellated .step files) so Finder never crashes.
        let fallbackReply = QLThumbnailReply(contextSize: contextSize) {
            Self.drawFallbackCard(in: contextSize, badge: badge)
        }
        fallbackReply.extensionBadge = badge
        handler(fallbackReply, nil)
    }

    // MARK: - FFI Bridge

    private nonisolated static func renderQuickLookPNG(
        filePath: String,
        width: UInt32,
        height: UInt32
    ) -> Data? {
        guard !filePath.isEmpty, width > 0, height > 0 else {
            return nil
        }

        var byteCount: Int = 0
        let rawPtr: UnsafeMutablePointer<UInt8>? = filePath.withCString { cPath in
            bomcad_quicklook_png(cPath, width, height, &byteCount)
        }

        guard let ptr = rawPtr else {
            return nil
        }
        defer {
            bomcad_bytes_free(ptr, byteCount)
        }

        guard byteCount > 0 else {
            return nil
        }
        return Data(bytes: ptr, count: byteCount)
    }

    // MARK: - Drawing

    private nonisolated static func isValidPNG(_ data: Data) -> Bool {
        guard data.count >= 8 else { return false }
        return NSImage(data: data) != nil
    }

    private nonisolated static func resolvedContextSize(for request: QLFileThumbnailRequest) -> CGSize {
        let minSize = request.minimumSize
        let maxSize = request.maximumSize
        let width = max(minSize.width, max(maxSize.width, 64))
        let height = max(minSize.height, max(maxSize.height, 64))
        return CGSize(width: width, height: height)
    }

    private nonisolated static func drawRenderedImage(_ image: NSImage, into contextSize: CGSize) -> Bool {
        guard let context = NSGraphicsContext.current else {
            return false
        }

        let bounds = NSRect(origin: .zero, size: contextSize)
        context.saveGraphicsState()
        defer { context.restoreGraphicsState() }

        context.imageInterpolation = .high

        // Subtle neutral stage backdrop so aspect-fitted non-square renders have zero harsh seams.
        NSColor(srgbRed: 0x4F / 255.0, green: 0x5B / 255.0, blue: 0x62 / 255.0, alpha: 1.0).setFill()
        bounds.fill()

        let srcSize = image.size
        guard srcSize.width > 0, srcSize.height > 0 else {
            return false
        }

        let aspectSrc = srcSize.width / srcSize.height
        let aspectDst = bounds.width / max(bounds.height, 1.0)
        let targetRect: NSRect
        if abs(aspectSrc - aspectDst) < 0.01 {
            targetRect = bounds
        } else if aspectSrc > aspectDst {
            let fittedHeight = bounds.width / aspectSrc
            targetRect = NSRect(
                x: bounds.minX,
                y: bounds.minY + (bounds.height - fittedHeight) * 0.5,
                width: bounds.width,
                height: fittedHeight
            )
        } else {
            let fittedWidth = bounds.height * aspectSrc
            targetRect = NSRect(
                x: bounds.minX + (bounds.width - fittedWidth) * 0.5,
                y: bounds.minY,
                width: fittedWidth,
                height: bounds.height
            )
        }

        image.draw(
            in: targetRect,
            from: NSRect(origin: .zero, size: srcSize),
            operation: .sourceOver,
            fraction: 1.0
        )
        return true
    }

    private nonisolated static func drawFallbackCard(in contextSize: CGSize, badge: String) -> Bool {
        guard let cgContext = NSGraphicsContext.current?.cgContext else {
            return false
        }

        let rect = CGRect(origin: .zero, size: contextSize)
        cgContext.saveGState()
        defer { cgContext.restoreGState() }

        // Charcoal-slate studio gradient background matching BOMCAD design tokens.
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let topColor = CGColor(colorSpace: colorSpace, components: [0x22 / 255.0, 0x2C / 255.0, 0x33 / 255.0, 1.0])!
        let bottomColor = CGColor(colorSpace: colorSpace, components: [0x17 / 255.0, 0x1D / 255.0, 0x21 / 255.0, 1.0])!
        if let gradient = CGGradient(colorsSpace: colorSpace, colors: [bottomColor, topColor] as CFArray, locations: [0.0, 1.0]) {
            cgContext.drawLinearGradient(
                gradient,
                start: CGPoint(x: rect.midX, y: rect.minY),
                end: CGPoint(x: rect.midX, y: rect.maxY),
                options: []
            )
        }

        // Precision isometric CAD wireframe cube in center.
        let side = min(rect.width, rect.height)
        let center = CGPoint(x: rect.midX, y: rect.midY + side * 0.04)
        let radius = side * 0.27
        let dx = radius * cos(.pi / 6.0)
        let dy = radius * sin(.pi / 6.0)

        let top = CGPoint(x: center.x, y: center.y + radius)
        let upperRight = CGPoint(x: center.x + dx, y: center.y + dy)
        let lowerRight = CGPoint(x: center.x + dx, y: center.y - dy)
        let bottom = CGPoint(x: center.x, y: center.y - radius)
        let lowerLeft = CGPoint(x: center.x - dx, y: center.y - dy)
        let upperLeft = CGPoint(x: center.x - dx, y: center.y + dy)

        // Subtle shaded faces
        cgContext.setFillColor(CGColor(colorSpace: colorSpace, components: [0x35 / 255.0, 0x42 / 255.0, 0x4A / 255.0, 0.75])!)
        cgContext.beginPath()
        cgContext.move(to: top)
        cgContext.addLine(to: upperRight)
        cgContext.addLine(to: center)
        cgContext.addLine(to: upperLeft)
        cgContext.closePath()
        cgContext.fillPath()

        cgContext.setFillColor(CGColor(colorSpace: colorSpace, components: [0x24 / 255.0, 0x2E / 255.0, 0x35 / 255.0, 0.85])!)
        cgContext.beginPath()
        cgContext.move(to: upperLeft)
        cgContext.addLine(to: center)
        cgContext.addLine(to: bottom)
        cgContext.addLine(to: lowerLeft)
        cgContext.closePath()
        cgContext.fillPath()

        // Crisp warm-white outer & inner CAD edges
        let strokeWidth = max(1.2, side * 0.022)
        cgContext.setStrokeColor(CGColor(colorSpace: colorSpace, components: [0xE9 / 255.0, 0xEE / 255.0, 0xF0 / 255.0, 0.92])!)
        cgContext.setLineWidth(strokeWidth)
        cgContext.setLineJoin(.round)
        cgContext.setLineCap(.round)

        cgContext.beginPath()
        cgContext.move(to: top)
        cgContext.addLine(to: upperRight)
        cgContext.addLine(to: lowerRight)
        cgContext.addLine(to: bottom)
        cgContext.addLine(to: lowerLeft)
        cgContext.addLine(to: upperLeft)
        cgContext.closePath()
        cgContext.move(to: upperLeft)
        cgContext.addLine(to: center)
        cgContext.addLine(to: upperRight)
        cgContext.move(to: center)
        cgContext.addLine(to: bottom)
        cgContext.strokePath()

        // Warm-orange accent dimension rule below cube
        let ruleY = rect.minY + side * 0.16
        let ruleHalf = side * 0.24
        cgContext.setStrokeColor(CGColor(colorSpace: colorSpace, components: [0xFF / 255.0, 0x7A / 255.0, 0x3C / 255.0, 1.0])!)
        cgContext.setLineWidth(max(1.5, side * 0.026))
        cgContext.beginPath()
        cgContext.move(to: CGPoint(x: rect.midX - ruleHalf, y: ruleY))
        cgContext.addLine(to: CGPoint(x: rect.midX + ruleHalf, y: ruleY))
        cgContext.strokePath()

        // Subtle label pill for larger thumbnails
        if side >= 96 && !badge.isEmpty {
            let fontSize = max(9.0, min(14.0, side * 0.085))
            let attrs: [NSAttributedString.Key: Any] = [
                .font: NSFont.monospacedSystemFont(ofSize: fontSize, weight: .semibold),
                .foregroundColor: NSColor(srgbRed: 0xA3 / 255.0, green: 0xB0 / 255.0, blue: 0xB6 / 255.0, alpha: 0.9)
            ]
            let attrStr = NSAttributedString(string: badge, attributes: attrs)
            let textSize = attrStr.size()
            let textOrigin = CGPoint(
                x: rect.midX - textSize.width * 0.5,
                y: rect.minY + side * 0.055
            )
            attrStr.draw(at: textOrigin)
        }

        return true
    }

    private nonisolated static func extensionBadge(for url: URL) -> String {
        let lowerName = url.lastPathComponent.lowercased()
        if lowerName.hasSuffix(".step.mesh") {
            return "MESH"
        }
        if lowerName.hasSuffix(".gcode.3mf") {
            return "3MF"
        }
        switch url.pathExtension.lowercased() {
        case "stl": return "STL"
        case "3mf": return "3MF"
        case "glb": return "GLB"
        case "gltf": return "GLTF"
        case "obj": return "OBJ"
        case "step", "stp": return "STEP"
        case "mesh": return "MESH"
        case "gcode", "gco": return "GCODE"
        default:
            let ext = url.pathExtension.uppercased()
            return ext.isEmpty ? "CAD" : String(ext.prefix(5))
        }
    }
}
