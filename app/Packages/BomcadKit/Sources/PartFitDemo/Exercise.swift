import AppKit
import Engine
import Stage

/// `--exercise <folder>`: watches a fit open, then frames its tightest point and draws it apart,
/// writing a picture of the window at each step into the folder, and quits.
@MainActor
enum Exercise {
    static var tab: TabModel?

    static func run(into folder: URL) async {
        setvbuf(stdout, nil, _IOLBF, 0)
        let opened = Date()
        var window: NSWindow?
        var stage: StageLayerView?
        var failures = 0
        func check(_ ok: Bool, _ what: String) {
            print(ok ? "ok  " : "FAIL", what)
            if !ok { failures += 1 }
        }
        func picture(_ name: String) {
            guard let window else { return }
            let out = folder.appending(path: name + ".png").path
            let capture = Process()
            capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            capture.arguments = ["-x", "-o", "-l\(window.windowNumber)", out]
            try? capture.run()
            capture.waitUntilExit()
            print("     picture", out, String(format: "at %.1f s", Date().timeIntervalSince(opened)))
        }
        func settle(_ seconds: Double) async { try? await Task.sleep(for: .seconds(seconds)) }
        func report() async -> [String: JSONValue] {
            guard let value = try? await stage?.model.command(["do": "fit.report"]), case .object(let object) = value else { return [:] }
            return object
        }

        // The first moments: what is on the stage while the fit is measured.
        for (at, name) in [(0.6, "01-at-once"), (1.5, "02-measuring"), (3.0, "03-later")] {
            await settle(at - Date().timeIntervalSince(opened))
            window = window ?? NSApp.windows.first { $0.isVisible }
            stage = stage ?? window?.contentView?.first(StageLayerView.self)
            if let stage {
                print("     drawn: \(stage.model.hasDrawn), loading: \(stage.model.isLoading), status: \((await report())["status"]?.string ?? "-")")
            }
            picture(name)
        }
        guard let stage else { return fail("no stage on screen") }
        check(stage.model.hasDrawn, "the parts are on the stage within 3 s")
        let deadline = Date().addingTimeInterval(120)
        while (await report())["status"]?.string == "measuring", Date() < deadline { await settle(0.25) }
        await settle(1)
        print("     measured at \(String(format: "%.1f", Date().timeIntervalSince(opened))) s: \((await report())["status"]?.string ?? "-")")
        check(stage.model.isLoading == false, "the Loading capsule has cleared")
        let distance = tab?.viewAsItStands.options["distance"]?.number ?? 0
        picture("04-measured")

        _ = try? await stage.model.command(["do": "frame", "on": "tightest"])
        await settle(1)
        let near = tab?.viewAsItStands.options["distance"]?.number ?? 0
        check(near < distance * 0.8, "Show where it is tightest zooms in: \(distance) -> \(near)")
        picture("05-tightest")

        // Framed on the two parts as drawn, from where the camera looks now.
        _ = try? await stage.model.command(["do": "frame", "on": "parts"])
        await settle(1)
        let parts = tab?.viewAsItStands.options["distance"]?.number ?? 0
        check(abs(distance - parts) <= parts * 0.25, "by default both parts are framed whole: \(distance) mm away, \(parts) mm framing the two parts")
        _ = try? await stage.model.command(["do": "pose", "pose": "apart"])
        await settle(1.5)
        let apart = tab?.viewAsItStands.options["distance"]?.number ?? 0
        check(apart >= parts, "Apart stands back to keep both parts in view: \(parts) -> \(apart)")
        picture("06-apart")

        // Another fit, with the GPU and model already warm: the parts are drawn at once.
        if let other = CommandLine.arguments.firstIndex(of: "--other").map({ CommandLine.arguments[$0 + 1] }), let tab {
            tab.show(ViewSpec(view: "fit", name: other))
            let shown = Date()
            await settle(0.4)
            let next = window?.contentView?.first(StageLayerView.self)
            print("     \(other) after 0.4 s: drawn \(next?.model.hasDrawn ?? false), loading \(next?.model.isLoading ?? true)")
            picture("07-other-at-once")
            while next?.model.isLoading == true, Date().timeIntervalSince(shown) < 30 { await settle(0.1) }
            check(Date().timeIntervalSince(shown) < 2, String(format: "%@ is loaded in %.1f s", other, Date().timeIntervalSince(shown)))
            await settle(2)
            picture("08-other")
        }

        print(failures == 0 ? "every check passed" : "\(failures) checks failed")
        exit(failures == 0 ? 0 : 1)
    }

    private static func fail(_ message: String) {
        FileHandle.standardError.write(Data((message + "\n").utf8))
        exit(1)
    }
}

extension NSView {
    func first<T: NSView>(_ type: T.Type) -> T? {
        if let me = self as? T { return me }
        for view in subviews {
            if let found = view.first(type) { return found }
        }
        return nil
    }
}
