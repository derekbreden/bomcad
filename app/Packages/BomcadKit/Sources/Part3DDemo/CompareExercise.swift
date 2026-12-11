import AppKit
import Engine
import Part3D
import Stage
import SwiftUI

/// `--exercise-compare <folder>`: on a tab showing a model compared with its version before
/// (`--link "3d/<name>?compare=wipe"`), drags the wipe's knob, flips with a held button and a held
/// Space, and checks whether View › Compare with Previous Version would be enabled as the kept
/// version comes and goes, with synthesised events sent through the window. Prints each check,
/// writes a picture after each step into the folder, and quits.
@MainActor
enum CompareExercise {
    static var tab: TabModel?

    static func run(into folder: URL) async {
        setvbuf(stdout, nil, _IOLBF, 0)
        try? await Task.sleep(for: .seconds(3))
        guard let window = NSApp.windows.first(where: { $0.isVisible }), let tab else { return fail("no window on screen") }
        AppFrame.host(tab, in: window)
        // SwiftUI's gestures take a pointer only in the key window of the active app.
        NSApp.activate()
        window.makeKeyAndOrderFront(nil)
        try? await Task.sleep(for: .seconds(4))
        guard let stage = window.contentView?.first(StageLayerView.self) else { return fail("no stage on screen") }
        let model = stage.model
        var failures = 0
        func check(_ ok: Bool, _ what: String) {
            print(ok ? "ok  " : "FAIL", what)
            if !ok { failures += 1 }
        }
        func settle(_ seconds: Double = 0.6) async { try? await Task.sleep(for: .seconds(seconds)) }
        func picture(_ name: String) {
            let out = folder.appending(path: name + ".png").path
            let capture = Process()
            capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            capture.arguments = ["-x", "-o", "-l\(window.windowNumber)", out]
            try? capture.run()
            capture.waitUntilExit()
            print("     picture", out)
        }
        func report() async -> [String: JSONValue] {
            guard case .object(let fields) = try? await model.command(["do": "compare.report"]) else { return [:] }
            return fields
        }
        for _ in 0..<100 where await report()["status"]?.string == "comparing" {
            await settle(0.2)
        }
        check(await report()["status"]?.string == "ready", "the comparison is ready: \(await report()["status"]?.string ?? "no report")")
        await settle(1)
        picture("c1-wipe")

        // The wipe's knob, in the middle of the stage, dragged a quarter of the way left.
        func mouse(_ type: NSEvent.EventType, _ p: CGPoint) {
            NSApp.sendEvent(NSEvent.mouseEvent(
                with: type, location: p, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: type == .leftMouseUp ? 0 : 1)!)
        }
        if let done = element(labelled: "Done", in: window) {
            print("DEBUG done at", done)
            mouse(.leftMouseDown, done); mouse(.leftMouseUp, done)
            await settle(1.5)
            print("DEBUG compare after Done:", tab.current.options["compare"] ?? .null)
        } else {
            let all = AccessibilityWalk.elements(of: window)
            print("DEBUG no Done", all.count, all.filter { !$0.name.isEmpty }.map { "\($0.role):\($0.name)" }.suffix(60))
        }
        let area = stage.convert(stage.bounds, to: nil)
        let knob = CGPoint(x: area.midX, y: area.midY)
        mouse(.leftMouseDown, knob)
        for i in 1...10 {
            mouse(.leftMouseDragged, CGPoint(x: knob.x - area.width / 4 * Double(i) / 10, y: knob.y))
            try? await Task.sleep(for: .milliseconds(16))
        }
        mouse(.leftMouseUp, CGPoint(x: knob.x - area.width / 4, y: knob.y))
        await settle(1)
        let wiped = await report()["wipe"]?.number ?? -1
        check(abs(wiped - 0.25) < 0.02, "dragging the knob a quarter left puts the divider at a quarter: \(wiped)")
        let kept = tab.current.options["wipe"]?.number ?? 0.5
        check(abs(kept - 0.25) < 0.02, "the tab's view keeps where the divider was left: \(kept)")
        picture("c2-wiped")

        // Flip, chosen on the compare capsule's segments.
        guard let segments = window.contentView?.all(NSSegmentedControl.self).first(where: { control in (0..<control.segmentCount).contains { control.label(forSegment: $0) == "Flip" } })
        else { return fail("no Wipe, Difference, Flip control") }
        segments.selectedSegment = 2
        _ = segments.sendAction(segments.action, to: segments.target)
        await settle(1.5)
        check(await report()["mode"]?.string == "flip", "Flip is chosen: \(await report()["mode"]?.string ?? "")")

        // Space held: the earlier version; let go: the current one.
        func space(_ type: NSEvent.EventType) {
            NSApp.sendEvent(NSEvent.keyEvent(
                with: type, location: .zero, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, characters: " ", charactersIgnoringModifiers: " ",
                isARepeat: false, keyCode: 49)!)
        }
        space(.keyDown)
        await settle()
        check(await report()["flipped"]?.bool == true, "holding Space shows the earlier version")
        picture("c3-space-held")
        space(.keyUp)
        await settle()
        check(await report()["flipped"]?.bool == false, "letting Space go shows the current version again")

        // The Flip button, held and let go.
        var found: CGPoint?
        for _ in 0..<10 where found == nil {
            found = element(labelled: "Showing the current version", in: window)
            if found == nil { await settle(0.3) }
        }
        guard let button = found else { return fail("no Flip button") }
        mouse(.leftMouseDown, button)
        await settle()
        check(await report()["flipped"]?.bool == true, "holding the Flip button shows the earlier version")
        picture("c4-button-held")
        mouse(.leftMouseUp, button)
        await settle()
        check(await report()["flipped"]?.bool == false, "letting the Flip button go shows the current version again")

        // View › Compare with Previous Version follows the kept version.
        let versions = PreviousVersions.of(tab)
        _ = versions.held()
        await settle()
        check(versions.held(), "the menu item is enabled while the version before is kept")
        _ = try? await tab.engine.call("versions.clear", as: JSONValue.self)
        _ = versions.held()
        await settle()
        check(!versions.held(), "and disabled once it is let go")

        print(failures == 0 ? "every check passed" : "\(failures) checks failed")
        exit(failures == 0 ? 0 : 1)
    }

    /// The middle of the element VoiceOver reads as `label`, in the window's coordinates.
    private static func element(labelled label: String, in window: NSWindow) -> CGPoint? {
        func visit(_ element: Any, depth: Int) -> NSRect? {
            guard depth < 48, let object = element as? NSObject else { return nil }
            let names = [object.accessibilityAttributeValue(.description), object.accessibilityAttributeValue(.title)].compactMap { $0 as? String }
            if names.contains(label), let at = object.accessibilityAttributeValue(.position) as? NSPoint,
                let size = object.accessibilityAttributeValue(.size) as? NSSize
            {
                return NSRect(origin: at, size: size)
            }
            for child in object.accessibilityAttributeValue(.children) as? [Any] ?? [] {
                if let found = visit(child, depth: depth + 1) { return found }
            }
            return nil
        }
        guard let top = visit(window, depth: 0) else { return nil }
        // Accessibility measures from the top of the main screen, down.
        let height = NSScreen.screens.first?.frame.height ?? 0
        let inWindow = window.convertFromScreen(NSRect(x: top.minX, y: height - top.maxY, width: top.width, height: top.height))
        return CGPoint(x: inWindow.midX, y: inWindow.midY)
    }

    private static func fail(_ message: String) {
        FileHandle.standardError.write(Data((message + "\n").utf8))
        exit(1)
    }
}

extension NSView {
    func all<T: NSView>(_ type: T.Type) -> [T] {
        (self as? T).map { [$0] } ?? [] + subviews.flatMap { $0.all(type) }
    }
}
