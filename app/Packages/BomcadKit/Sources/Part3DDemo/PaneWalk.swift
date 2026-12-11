import AppKit
import ApplicationServices
import Engine
import Stage

/// `--walk-panes [--print <name>] [--pictures <folder>]`: the app's three columns (sidebar,
/// stage and Details) around a tab, read whole in process and by a reader in another process
/// after each step a person takes: selecting a solid with a click so Details shows its pick,
/// clearing it, switching to Print and back, and the project's lists reloading. A read that
/// loops between AppKit and SwiftUI ends the process; finishing prints the line "walked".
@MainActor
enum PaneWalk {
    static var tab: TabModel?

    static func run() async {
        setvbuf(stdout, nil, _IOLBF, 0)
        try? await Task.sleep(for: .seconds(3))
        guard let window = NSApp.windows.first(where: { $0.isVisible }), let tab else { return fail("no window on screen") }
        AppFrame.host(tab, in: window)
        try? await Task.sleep(for: .seconds(5))
        // SwiftUI builds its accessibility tree once a client from outside has asked for it.
        let pid = getpid()
        await Task.detached {
            let app = AXUIElementCreateApplication(pid)
            AXUIElementSetMessagingTimeout(app, 5)
            AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
            var windows: CFTypeRef?
            AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &windows)
        }.value
        func walk(_ step: String) async {
            try? await Task.sleep(for: .seconds(1.5))
            let outside = await AccessibilityWalk.readFromAnotherProcess()
            let elements = AccessibilityWalk.elements(of: window, everyAttribute: true)
            print("\(step): \(elements.count) elements read in process, \(outside.map(String.init) ?? "none") from another process")
            if let folder = CommandLine.arguments.firstIndex(of: "--pictures").map({ CommandLine.arguments[$0 + 1] }) {
                let capture = Process()
                capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
                capture.arguments = ["-x", "-o", "-l\(window.windowNumber)", folder + "/" + step.replacingOccurrences(of: " ", with: "-") + ".png"]
                try? capture.run()
                capture.waitUntilExit()
            }
        }
        await walk("shown")

        // A click on a window that is not key only brings it forward.
        for _ in 0..<20 where !window.isKeyWindow {
            NSApp.activate(ignoringOtherApps: true)
            window.makeKeyAndOrderFront(nil)
            try? await Task.sleep(for: .seconds(0.25))
        }

        if let stage = window.contentView?.first(StageLayerView.self) {
            let middle = stage.convert(CGPoint(x: stage.bounds.midX, y: stage.bounds.midY), to: nil)
            for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                if let event = NSEvent.mouseEvent(
                    with: type, location: middle, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)
                {
                    window.sendEvent(event)
                }
            }
            try? await Task.sleep(for: .seconds(1.5))
        }
        print("selected by a click: \(tab.pick ?? "nothing")")
        await walk("selected")

        if let stage = window.contentView?.first(StageLayerView.self) {
            await stage.model.clearSelection()
        }
        tab.pick = nil
        await walk("cleared")

        if let name = CommandLine.arguments.firstIndex(of: "--print").map({ CommandLine.arguments[$0 + 1] }) {
            tab.show(ViewSpec(view: "print", name: name))
            try? await Task.sleep(for: .seconds(4))
            await walk("switched to Print")
            tab.goBack()
            try? await Task.sleep(for: .seconds(3))
            await walk("back to 3D")
        }

        tab.pick = "solid: bracket"
        await walk("selected again")
        _ = try? await tab.engine.call("project.refresh", ["project": tab.project.project], as: Refreshed.self)
        await walk("lists reloaded")
        print("walked")
        exit(0)
    }

    private struct Refreshed: Decodable, Sendable {}

    private static func fail(_ message: String) {
        FileHandle.standardError.write(Data((message + "\n").utf8))
        exit(1)
    }
}
