import AppKit
import BomcadFFI
import Foundation
import Quartz

/// Finder Spacebar Quick Look preview extension for BOMCAD 3D CAD & manufacturing files.
/// Renders a 1024x768 studio image via `bomcad_quicklook_png` paired with a dark-slate summary banner.
@MainActor
final class PreviewProvider: NSViewController, QLPreviewingController {
    private nonisolated static let renderWidth: UInt32 = 1024
    private nonisolated static let renderHeight: UInt32 = 768
    private static let bannerHeight: CGFloat = 60

    private nonisolated final class CompletionBox: @unchecked Sendable {
        private let handler: (Error?) -> Void

        init(_ handler: @escaping (Error?) -> Void) {
            self.handler = handler
        }

        func complete(_ error: Error?) {
            handler(error)
        }
    }

    private nonisolated enum PreviewError: LocalizedError {
        case invalidFileURL
        case unreadableFile(String)

        var errorDescription: String? {
            switch self {
            case .invalidFileURL:
                return "BOMCAD preview request did not contain a local file URL."
            case .unreadableFile(let path):
                return "BOMCAD could not read file at \(path)."
            }
        }
    }

    private nonisolated struct FileMetadata: Sendable {
        let fileName: String
        let parentFolder: String
        let formatLabel: String
        let fileSizeText: String
        let modifiedText: String
    }

    private nonisolated struct RenderOutcome: Sendable {
        let pngData: Data?
        let metadata: FileMetadata
    }

    // MARK: - UI Controls

    private let stageBackdrop = StageBackdropView()
    private let previewImageView = NSImageView()
    private let fallbackStack = NSStackView()
    private let fallbackTitleLabel = NSTextField(labelWithString: "")
    private let fallbackSubtitleLabel = NSTextField(labelWithString: "")

    private let bannerContainer = NSView()
    private let bannerHairline = NSView()
    private let formatBadgeContainer = NSView()
    private let formatBadgeLabel = NSTextField(labelWithString: "CAD")
    private let fileNameLabel = NSTextField(labelWithString: "")
    private let folderPathLabel = NSTextField(labelWithString: "")
    private let sizeChipLabel = NSTextField(labelWithString: "")
    private let resolutionChipLabel = NSTextField(labelWithString: "1024 × 768")
    private let modifiedLabel = NSTextField(labelWithString: "")
    private let brandLabel = NSTextField(labelWithString: "BOMCAD")

    // MARK: - View Lifecycle

    override func loadView() {
        let root = NSView(frame: NSRect(x: 0, y: 0, width: 1024, height: 768 + Self.bannerHeight))
        root.wantsLayer = true
        root.layer?.backgroundColor = Self.color(hex: 0x171D21).cgColor
        self.view = root
        self.preferredContentSize = NSSize(width: 1024, height: 768 + Self.bannerHeight)

        configureHierarchy(in: root)
    }

    // MARK: - QLPreviewingController

    nonisolated func preparePreviewOfFile(
        at url: URL,
        completionHandler handler: @escaping (Error?) -> Void
    ) {
        guard url.isFileURL else {
            handler(PreviewError.invalidFileURL)
            return
        }

        let targetWidth = Self.renderWidth
        let targetHeight = Self.renderHeight
        let completion = CompletionBox(handler)

        DispatchQueue.global(qos: .userInitiated).async {
            let accessing = url.startAccessingSecurityScopedResource()
            defer {
                if accessing {
                    url.stopAccessingSecurityScopedResource()
                }
            }

            let filePath = url.path
            guard FileManager.default.isReadableFile(atPath: filePath) else {
                DispatchQueue.main.async {
                    completion.complete(PreviewError.unreadableFile(filePath))
                }
                return
            }

            let metadata = Self.readFileMetadata(for: url)
            let pngData = Self.renderStudioPNG(
                filePath: filePath,
                width: targetWidth,
                height: targetHeight
            )
            let outcome = RenderOutcome(pngData: pngData, metadata: metadata)

            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    _ = self.view
                    self.apply(outcome: outcome)
                }
                completion.complete(nil)
            }
        }
    }

    // MARK: - UI Assembly

    private func configureHierarchy(in root: NSView) {
        stageBackdrop.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(stageBackdrop)

        previewImageView.translatesAutoresizingMaskIntoConstraints = false
        previewImageView.imageScaling = .scaleProportionallyUpOrDown
        previewImageView.imageAlignment = .alignCenter
        previewImageView.imageFrameStyle = .none
        previewImageView.wantsLayer = true
        stageBackdrop.addSubview(previewImageView)

        // Fallback studio card shown if a raw CAD file (e.g., untessellated .step) has no raster preview.
        fallbackStack.translatesAutoresizingMaskIntoConstraints = false
        fallbackStack.orientation = .vertical
        fallbackStack.alignment = .centerX
        fallbackStack.spacing = 8
        fallbackStack.isHidden = true

        fallbackTitleLabel.font = NSFont.systemFont(ofSize: 16, weight: .semibold)
        fallbackTitleLabel.textColor = Self.color(hex: 0xE9EEF0)
        fallbackTitleLabel.alignment = .center

        fallbackSubtitleLabel.font = NSFont.systemFont(ofSize: 12.5, weight: .regular)
        fallbackSubtitleLabel.textColor = Self.color(hex: 0xA3B0B6)
        fallbackSubtitleLabel.alignment = .center
        fallbackSubtitleLabel.maximumNumberOfLines = 2

        fallbackStack.addArrangedSubview(fallbackTitleLabel)
        fallbackStack.addArrangedSubview(fallbackSubtitleLabel)
        stageBackdrop.addSubview(fallbackStack)

        // Bottom dark-slate summary banner
        bannerContainer.translatesAutoresizingMaskIntoConstraints = false
        bannerContainer.wantsLayer = true
        bannerContainer.layer?.backgroundColor = Self.color(hex: 0x171D21).cgColor
        root.addSubview(bannerContainer)

        bannerHairline.translatesAutoresizingMaskIntoConstraints = false
        bannerHairline.wantsLayer = true
        bannerHairline.layer?.backgroundColor = NSColor.white.withAlphaComponent(0.08).cgColor
        bannerContainer.addSubview(bannerHairline)

        // Warm-orange format pill (#ff7a3c with deep ink #1d0e05)
        formatBadgeContainer.translatesAutoresizingMaskIntoConstraints = false
        formatBadgeContainer.wantsLayer = true
        formatBadgeContainer.layer?.backgroundColor = Self.color(hex: 0xFF7A3C).cgColor
        formatBadgeContainer.layer?.cornerRadius = 6

        formatBadgeLabel.translatesAutoresizingMaskIntoConstraints = false
        formatBadgeLabel.font = NSFont.monospacedSystemFont(ofSize: 10.5, weight: .bold)
        formatBadgeLabel.textColor = Self.color(hex: 0x1D0E05)
        formatBadgeLabel.lineBreakMode = .byClipping
        formatBadgeContainer.addSubview(formatBadgeLabel)

        fileNameLabel.translatesAutoresizingMaskIntoConstraints = false
        fileNameLabel.font = NSFont.systemFont(ofSize: 13.5, weight: .semibold)
        fileNameLabel.textColor = Self.color(hex: 0xE9EEF0)
        fileNameLabel.lineBreakMode = .byTruncatingMiddle

        folderPathLabel.translatesAutoresizingMaskIntoConstraints = false
        folderPathLabel.font = NSFont.systemFont(ofSize: 11, weight: .regular)
        folderPathLabel.textColor = Self.color(hex: 0x74838A)
        folderPathLabel.lineBreakMode = .byTruncatingMiddle

        let titleStack = NSStackView(views: [fileNameLabel, folderPathLabel])
        titleStack.translatesAutoresizingMaskIntoConstraints = false
        titleStack.orientation = .vertical
        titleStack.alignment = .leading
        titleStack.spacing = 2

        sizeChipLabel.translatesAutoresizingMaskIntoConstraints = false
        sizeChipLabel.font = NSFont.monospacedSystemFont(ofSize: 11.5, weight: .medium)
        sizeChipLabel.textColor = Self.color(hex: 0xA3B0B6)

        resolutionChipLabel.translatesAutoresizingMaskIntoConstraints = false
        resolutionChipLabel.font = NSFont.monospacedSystemFont(ofSize: 11.5, weight: .medium)
        resolutionChipLabel.textColor = Self.color(hex: 0x74838A)

        modifiedLabel.translatesAutoresizingMaskIntoConstraints = false
        modifiedLabel.font = NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .regular)
        modifiedLabel.textColor = Self.color(hex: 0x74838A)

        brandLabel.translatesAutoresizingMaskIntoConstraints = false
        brandLabel.font = NSFont.monospacedSystemFont(ofSize: 10.5, weight: .semibold)
        brandLabel.textColor = Self.color(hex: 0x74838A)

        let metricsTopRow = NSStackView(views: [sizeChipLabel, makeDividerDot(), resolutionChipLabel, makeDividerDot(), brandLabel])
        metricsTopRow.translatesAutoresizingMaskIntoConstraints = false
        metricsTopRow.orientation = .horizontal
        metricsTopRow.alignment = .centerY
        metricsTopRow.spacing = 8

        let metricsStack = NSStackView(views: [metricsTopRow, modifiedLabel])
        metricsStack.translatesAutoresizingMaskIntoConstraints = false
        metricsStack.orientation = .vertical
        metricsStack.alignment = .trailing
        metricsStack.spacing = 2

        bannerContainer.addSubview(formatBadgeContainer)
        bannerContainer.addSubview(titleStack)
        bannerContainer.addSubview(metricsStack)

        titleStack.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        metricsStack.setContentCompressionResistancePriority(.required, for: .horizontal)
        formatBadgeContainer.setContentHuggingPriority(.required, for: .horizontal)

        NSLayoutConstraint.activate([
            bannerContainer.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            bannerContainer.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            bannerContainer.bottomAnchor.constraint(equalTo: root.bottomAnchor),
            bannerContainer.heightAnchor.constraint(equalToConstant: Self.bannerHeight),

            bannerHairline.leadingAnchor.constraint(equalTo: bannerContainer.leadingAnchor),
            bannerHairline.trailingAnchor.constraint(equalTo: bannerContainer.trailingAnchor),
            bannerHairline.topAnchor.constraint(equalTo: bannerContainer.topAnchor),
            bannerHairline.heightAnchor.constraint(equalToConstant: 1),

            stageBackdrop.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            stageBackdrop.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            stageBackdrop.topAnchor.constraint(equalTo: root.topAnchor),
            stageBackdrop.bottomAnchor.constraint(equalTo: bannerContainer.topAnchor),

            previewImageView.leadingAnchor.constraint(equalTo: stageBackdrop.leadingAnchor),
            previewImageView.trailingAnchor.constraint(equalTo: stageBackdrop.trailingAnchor),
            previewImageView.topAnchor.constraint(equalTo: stageBackdrop.topAnchor),
            previewImageView.bottomAnchor.constraint(equalTo: stageBackdrop.bottomAnchor),

            fallbackStack.centerXAnchor.constraint(equalTo: stageBackdrop.centerXAnchor),
            fallbackStack.centerYAnchor.constraint(equalTo: stageBackdrop.centerYAnchor),
            fallbackStack.leadingAnchor.constraint(greaterThanOrEqualTo: stageBackdrop.leadingAnchor, constant: 40),
            fallbackStack.trailingAnchor.constraint(lessThanOrEqualTo: stageBackdrop.trailingAnchor, constant: -40),

            formatBadgeContainer.leadingAnchor.constraint(equalTo: bannerContainer.leadingAnchor, constant: 16),
            formatBadgeContainer.centerYAnchor.constraint(equalTo: bannerContainer.centerYAnchor),

            formatBadgeLabel.leadingAnchor.constraint(equalTo: formatBadgeContainer.leadingAnchor, constant: 8),
            formatBadgeLabel.trailingAnchor.constraint(equalTo: formatBadgeContainer.trailingAnchor, constant: -8),
            formatBadgeLabel.topAnchor.constraint(equalTo: formatBadgeContainer.topAnchor, constant: 4),
            formatBadgeLabel.bottomAnchor.constraint(equalTo: formatBadgeContainer.bottomAnchor, constant: -4),

            titleStack.leadingAnchor.constraint(equalTo: formatBadgeContainer.trailingAnchor, constant: 12),
            titleStack.centerYAnchor.constraint(equalTo: bannerContainer.centerYAnchor),
            titleStack.trailingAnchor.constraint(lessThanOrEqualTo: metricsStack.leadingAnchor, constant: -16),

            metricsStack.trailingAnchor.constraint(equalTo: bannerContainer.trailingAnchor, constant: -16),
            metricsStack.centerYAnchor.constraint(equalTo: bannerContainer.centerYAnchor),
        ])
    }

    private func makeDividerDot() -> NSTextField {
        let dot = NSTextField(labelWithString: "·")
        dot.font = NSFont.systemFont(ofSize: 11, weight: .semibold)
        dot.textColor = Self.color(hex: 0x74838A).withAlphaComponent(0.6)
        return dot
    }

    private func apply(outcome: RenderOutcome) {
        let meta = outcome.metadata
        formatBadgeLabel.stringValue = meta.formatLabel
        fileNameLabel.stringValue = meta.fileName
        folderPathLabel.stringValue = meta.parentFolder
        sizeChipLabel.stringValue = meta.fileSizeText
        modifiedLabel.stringValue = meta.modifiedText

        if let pngData = outcome.pngData, let image = NSImage(data: pngData) {
            previewImageView.image = image
            previewImageView.isHidden = false
            fallbackStack.isHidden = true
            let w = Int(image.size.width.rounded())
            let h = Int(image.size.height.rounded())
            resolutionChipLabel.stringValue = w > 0 && h > 0 ? "\(w) × \(h)" : "\(Self.renderWidth) × \(Self.renderHeight)"
        } else {
            previewImageView.image = nil
            previewImageView.isHidden = true
            fallbackStack.isHidden = false
            fallbackTitleLabel.stringValue = "\(meta.formatLabel) — \(meta.fileName)"
            fallbackSubtitleLabel.stringValue = "No tessellated preview mesh available. Open in BOMCAD to inspect or tessellate."
            resolutionChipLabel.stringValue = "No Mesh"
        }
    }

    // MARK: - Background FFI & File Metadata

    private nonisolated static func renderStudioPNG(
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

    private nonisolated static func readFileMetadata(for url: URL) -> FileMetadata {
        let fileName = url.lastPathComponent
        let parentFolder = url.deletingLastPathComponent().lastPathComponent
        let formatLabel = detectFormatLabel(for: url)

        let values = try? url.resourceValues(forKeys: [.fileSizeKey, .contentModificationDateKey])
        let sizeText: String
        if let bytes = values?.fileSize {
            let formatter = ByteCountFormatter()
            formatter.countStyle = .file
            sizeText = formatter.string(fromByteCount: Int64(bytes))
        } else {
            sizeText = "—"
        }

        let modifiedText: String
        if let date = values?.contentModificationDate {
            let formatter = DateFormatter()
            formatter.dateStyle = .medium
            formatter.timeStyle = .short
            modifiedText = "Updated \(formatter.string(from: date))"
        } else {
            modifiedText = ""
        }

        return FileMetadata(
            fileName: fileName,
            parentFolder: parentFolder,
            formatLabel: formatLabel,
            fileSizeText: sizeText,
            modifiedText: modifiedText
        )
    }

    private nonisolated static func detectFormatLabel(for url: URL) -> String {
        let lower = url.lastPathComponent.lowercased()
        if lower.hasSuffix(".step.mesh") {
            return "STEP.MESH"
        }
        if lower.hasSuffix(".gcode.3mf") {
            return "GCODE.3MF"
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
            return ext.isEmpty ? "CAD" : ext
        }
    }

    private static func color(hex: UInt32, alpha: CGFloat = 1.0) -> NSColor {
        NSColor(
            srgbRed: CGFloat((hex >> 16) & 0xFF) / 255.0,
            green: CGFloat((hex >> 8) & 0xFF) / 255.0,
            blue: CGFloat(hex & 0xFF) / 255.0,
            alpha: alpha
        )
    }
}

// MARK: - Neutral Slate Radial Stage Backdrop

@MainActor
private final class StageBackdropView: NSView {
    override func draw(_ dirtyRect: NSRect) {
        guard let ctx = NSGraphicsContext.current?.cgContext else {
            return
        }

        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let centerColor = CGColor(colorSpace: colorSpace, components: [0x75 / 255.0, 0x83 / 255.0, 0x8B / 255.0, 1.0])!
        let outerColor = CGColor(colorSpace: colorSpace, components: [0x4F / 255.0, 0x5B / 255.0, 0x62 / 255.0, 1.0])!

        if let gradient = CGGradient(
            colorsSpace: colorSpace,
            colors: [centerColor, outerColor] as CFArray,
            locations: [0.0, 1.0]
        ) {
            let center = CGPoint(x: bounds.midX, y: bounds.midY)
            let radius = hypot(bounds.width, bounds.height) * 0.55
            ctx.drawRadialGradient(
                gradient,
                startCenter: center,
                startRadius: 16,
                endCenter: center,
                endRadius: radius,
                options: [.drawsBeforeStartLocation, .drawsAfterEndLocation]
            )
        }
    }
}
