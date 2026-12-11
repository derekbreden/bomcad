import AppKit
import Engine

/// `Bomcad --snapshot <out.png|-> [--size 1440x900] [--open <folder or link>]… [--tabs N]
/// [--appearance light|dark] [--after 2.0]`: opens as usual, waits, writes a PNG of the front
/// window, and quits. `-` writes the PNG to standard output; `--open sample` opens the sample.
struct SnapshotRequest {
    var output: String
    var size = NSSize(width: 1440, height: 900)
    var opens: [String] = []
    var tabs = 1
    var appearance: NSAppearance?
    var after: TimeInterval = 2

    init?(arguments: [String]) {
        guard let index = arguments.firstIndex(of: "--snapshot"), arguments.indices.contains(index + 1) else { return nil }
        output = arguments[index + 1]
        var rest = arguments[(index + 2)...].makeIterator()
        while let flag = rest.next() {
            guard let value = rest.next() else { break }
            switch flag {
            case "--size":
                let parts = value.split(separator: "x").compactMap { Double($0) }
                if parts.count == 2 { size = NSSize(width: parts[0], height: parts[1]) }
            case "--open": opens.append(value)
            case "--tabs": tabs = max(1, Int(value) ?? 1)
            case "--appearance": appearance = NSAppearance(named: value == "dark" ? .darkAqua : .aqua)
            case "--after": after = TimeInterval(value) ?? after
            default: Self.say("snapshot: ignoring \(flag) \(value)")
            }
        }
    }

    static func say(_ text: String) {
        FileHandle.standardError.write(Data((text + "\n").utf8))
    }

    func run(model: AppModel) {
        for target in opens {
            if target == "sample" {
                model.openSample()
            } else if target.hasPrefix("/") {
                let path = FolderPath.standard(target)
                if let grant = model.bookmarks.grant(covering: path) {
                    if grant.path == path {
                        model.openRecent(path: path)
                    } else {
                        model.open(root: path, grant: grant.path, view: nil)
                    }
                } else {
                    Self.say(
                        "snapshot: Bomcad may read only folders opened in it. Open \(path) once with File › Open Folder…, then run this again.")
                    model.grantAndOpen(folder: URL(fileURLWithPath: path, isDirectory: true))
                }
            } else {
                model.open(link: target)
            }
        }
        if opens.isEmpty { WelcomeWindowController.shared.showWindow(nil) }
        NSApp.activate(ignoringOtherApps: true)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [self] in
            if tabs > 1, let front = frontProjectWindow?.windowController as? ProjectWindowController {
                for _ in 1..<tabs { front.newWindowForTab(nil) }
            }
            for window in NSApp.windows where window.windowController is ProjectWindowController {
                window.setContentSize(size)
                window.center()
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + max(0.5, after - 0.5)) { capture() }
        }
    }

    private var frontProjectWindow: NSWindow? {
        NSApp.orderedWindows.first { $0.windowController is ProjectWindowController }
    }

    private func capture() {
        let welcome = WelcomeWindowController.shared.window
        let window = frontProjectWindow ?? (welcome?.isVisible == true ? welcome : NSApp.orderedWindows.first { $0.isVisible })
        Task {
            guard let window, let png = await Self.png(of: window) else {
                Self.say("snapshot: no window to capture.")
                exit(1)
            }
            do {
                if output == "-" {
                    try FileHandle.standardOutput.write(contentsOf: png)
                } else {
                    try png.write(to: URL(fileURLWithPath: output), options: .atomic)
                }
                Self.say("snapshot: wrote \(output) (\(Int(window.frame.width))×\(Int(window.frame.height)) pt)")
                NSApp.terminate(nil)
            } catch {
                Self.say("snapshot: couldn't write \(output): \(error.localizedDescription) The app is sandboxed; pass - to write to standard output.")
                exit(1)
            }
        }
    }

    /// The window drawn in-process, frame and toolbar included, with the stage's own picture
    /// laid underneath the content column so a Metal stage shows through.
    static func png(of window: NSWindow) async -> Data? {
        guard let frame = window.contentView?.superview else { return nil }
        let scale = window.backingScaleFactor
        let bounds = frame.bounds
        guard let windowRep = frame.bitmapImageRepForCachingDisplay(in: bounds) else { return nil }
        frame.cacheDisplay(in: bounds, to: windowRep)

        var stage: (NSImage, NSRect)?
        if let controller = window.windowController as? ProjectWindowController, let content = controller.contentView,
            let tab = controller.tab, stageModes.contains(tab.current.view), let draw = tab.stagePicture,
            let data = await draw(Int(content.bounds.width * scale), Int(content.bounds.height * scale)),
            let image = NSImage(data: data)
        {
            stage = (image, content.convert(content.bounds, to: frame))
        }

        let width = Int(bounds.width * scale)
        let height = Int(bounds.height * scale)
        guard
            let canvas = NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: width, pixelsHigh: height, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
                isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)
        else { return nil }
        canvas.size = bounds.size
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: canvas)
        frame.effectiveAppearance.performAsCurrentDrawingAppearance {
            NSColor.windowBackgroundColor.setFill()
            bounds.fill()
        }
        if let (image, rect) = stage { image.draw(in: rect) }
        windowRep.draw(in: bounds, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
        if let sheet = window.attachedSheet, let sheetFrame = sheet.contentView?.superview,
            let sheetRep = sheetFrame.bitmapImageRepForCachingDisplay(in: sheetFrame.bounds)
        {
            sheetFrame.cacheDisplay(in: sheetFrame.bounds, to: sheetRep)
            let origin = NSPoint(x: sheet.frame.minX - window.frame.minX, y: sheet.frame.minY - window.frame.minY)
            sheetRep.draw(
                in: NSRect(origin: origin, size: sheetFrame.bounds.size), from: .zero, operation: .sourceOver, fraction: 1,
                respectFlipped: true, hints: nil)
        }
        NSGraphicsContext.restoreGraphicsState()
        return canvas.representation(using: .png, properties: [:])
    }
}
