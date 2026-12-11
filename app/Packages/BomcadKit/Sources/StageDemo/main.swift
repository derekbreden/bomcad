// StageDemo: one window on one model file, to check the stage's pixels and speed.
//
//   swift run StageDemo <model-file> [--snapshot out.png] [--size 1400x900] [--frames N]
//
// --snapshot writes the stage, drawn at the window's size in pixels, once the model is loaded,
// and quits. --frames orbits the model N frames once it is loaded, prints the mean and worst
// time between frames and the process's peak memory, and quits.

import AppKit
import Engine
import Stage
import SwiftUI

struct Options {
    var file: URL?
    var snapshot: URL?
    var size = CGSize(width: 1400, height: 900)
    var frames: Int?

    init(_ arguments: [String]) {
        var rest = arguments.dropFirst()[...]
        while let key = rest.popFirst() {
            switch key {
            case "--snapshot": snapshot = rest.popFirst().map { URL(fileURLWithPath: ($0 as NSString).expandingTildeInPath) }
            case "--size":
                let parts = (rest.popFirst() ?? "").split(separator: "x").compactMap { Double($0) }
                if parts.count == 2 { size = CGSize(width: parts[0], height: parts[1]) }
            case "--frames": frames = rest.popFirst().flatMap { Int($0) }
            default: file = URL(fileURLWithPath: (key as NSString).expandingTildeInPath).standardizedFileURL
            }
        }
    }
}

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

/// The most memory this process has held at once, in megabytes.
func peakMegabytes() -> Double {
    var info = rusage_info_v4()
    let status = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(getpid(), RUSAGE_INFO_V4, $0) }
    }
    return status == 0 ? Double(info.ri_lifetime_max_phys_footprint) / 1_000_000 : .nan
}

func ms(_ since: CFTimeInterval) -> String { String(format: "%.1f ms", (CACurrentMediaTime() - since) * 1000) }

let options = Options(CommandLine.arguments)
guard let file = options.file else {
    fail("usage: StageDemo <model-file> [--snapshot out.png] [--size 1400x900] [--frames N]")
}

@MainActor
final class Demo: NSObject, NSApplicationDelegate {
    let window: NSWindow
    let model: StageModel
    let file: URL
    let options: Options

    init(engine: Engine, file: URL, options: Options) {
        self.file = file
        self.options = options
        model = StageModel(engine: engine)
        window = NSWindow(
            contentRect: NSRect(origin: .zero, size: options.size),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered, defer: false)
        super.init()
        window.title = file.lastPathComponent
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: StageView(model: model).ignoresSafeArea())
        window.center()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        window.makeKeyAndOrderFront(nil)
        NSApp.activate()
        let shown = CACurrentMediaTime()
        model.show(file: file)
        Task { await run(shown: shown) }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    private func run(shown: CFTimeInterval) async {
        while model.isLoading {
            try? await Task.sleep(for: .milliseconds(2))
        }
        if let failure = model.failure { fail("\(file.path): \(failure)") }
        // The next frame drawn has the whole model on screen; an orbit of nothing asks for one
        // in case the stage has already drawn it and gone still.
        guard let layer = window.contentView?.firstSubview(of: StageLayerView.self) else { fail("no stage in the window") }
        let drawn = model.meter.count
        layer.orbit(by: 0)
        while model.meter.count == drawn {
            try? await Task.sleep(for: .milliseconds(1))
        }
        print("\(file.lastPathComponent): loaded and on screen \(ms(shown)) after show")
        let pixels = window.contentView.map { $0.convertToBacking($0.bounds).size } ?? options.size
        if let frames = options.frames {
            try? await Task.sleep(for: .milliseconds(300))
            model.meter.reset()
            var left = frames
            let start = CACurrentMediaTime()
            while left > 0 {
                let before = model.meter.count
                layer.orbit(by: 6)
                while model.meter.count == before {
                    try? await Task.sleep(for: .microseconds(200))
                }
                left -= 1
            }
            let seconds = CACurrentMediaTime() - start
            if let (mean, worst) = model.meter.intervals {
                print(String(format: "%d frames at %.0fx%.0f px: mean %.2f ms, worst %.2f ms (%.1f fps)",
                    frames, pixels.width, pixels.height, mean, worst, Double(frames) / seconds))
            }
        }
        if let output = options.snapshot {
            guard let png = await model.png(size: pixels) else { fail("the stage could not be drawn") }
            do {
                try png.write(to: output)
            } catch {
                fail("\(output.path): \(error.localizedDescription)")
            }
            print("wrote \(output.path) \(Int(pixels.width))x\(Int(pixels.height))")
        }
        if options.frames != nil || options.snapshot != nil {
            print(String(format: "peak memory %.0f MB", peakMegabytes()))
            exit(0)
        }
    }
}

extension NSView {
    func firstSubview<T: NSView>(of type: T.Type) -> T? {
        if let me = self as? T { return me }
        for view in subviews {
            if let found = view.firstSubview(of: type) { return found }
        }
        return nil
    }
}

let cache = FileManager.default.temporaryDirectory.appendingPathComponent("bomcad-stage-demo")
let engine: Engine
do {
    engine = try Engine(cacheDirectory: cache, appVersion: "demo")
} catch {
    fail("\(error)")
}
let app = NSApplication.shared
app.setActivationPolicy(.regular)
let demo = Demo(engine: engine, file: file, options: options)
app.delegate = demo
app.run()
