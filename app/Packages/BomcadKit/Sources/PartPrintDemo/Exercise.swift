import AppKit
import Engine
import Stage

/// `--exercise <folder>` on a project whose parts `--plates`, `--stale` and `--unsliced` name a
/// two-plate sliced file whose stated time disagrees with its moves, a slice older than its
/// model, and a part with no slice: plays, steps and scrubs the first with synthesised events,
/// colours it by speed and by filament, moves to its second plate, reads each notice as VoiceOver
/// would, writes a picture of the window at each step into the folder, and quits.
@MainActor
enum Exercise {
    static var tab: TabModel?

    static func run(into folder: URL) async {
        setvbuf(stdout, nil, _IOLBF, 0)
        func argument(_ key: String) -> String? {
            CommandLine.arguments.firstIndex(of: key).flatMap { $0 + 1 < CommandLine.arguments.count ? CommandLine.arguments[$0 + 1] : nil }
        }
        func settle(_ seconds: Double) async { try? await Task.sleep(for: .seconds(seconds)) }
        await settle(2)
        guard let window = NSApp.windows.first(where: { $0.isVisible }), let tab else { return fail("no window on screen") }
        for _ in 0..<20 where !window.isKeyWindow {
            NSApp.activate(ignoringOtherApps: true)
            window.makeKeyAndOrderFront(nil)
            await settle(0.25)
        }
        await settle(3)
        var failures = 0
        func check(_ ok: Bool, _ what: String) {
            print(ok ? "ok  " : "FAIL", what)
            if !ok { failures += 1 }
        }
        func picture(_ name: String) {
            let out = folder.appending(path: name + ".png").path
            let capture = Process()
            capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            capture.arguments = ["-x", "-o", "-l\(window.windowNumber)", out]
            try? capture.run()
            capture.waitUntilExit()
            print("     picture", out)
        }
        var stage: StageLayerView? { window.contentView?.first(StageLayerView.self) }
        func options() -> [String: JSONValue] { stage?.model.state().options ?? [:] }
        func summary() async -> [String: JSONValue] {
            guard let value = try? await stage?.model.command(["do": "summary"]), case .object(let object) = value else { return [:] }
            return object
        }
        // SwiftUI fills in the window's accessibility tree as a client reads it: read it a few
        // times before deciding something is not there.
        /// Every name and text VoiceOver can read in the window, once it has all been read.
        func texts(holding wanted: (String) -> Bool) async -> [String] {
            var found: [String] = []
            for _ in 0..<15 {
                found = Self.texts(of: window)
                if found.contains(where: wanted) { break }
                await settle(0.2)
            }
            return found
        }
        /// The element VoiceOver calls `name`, and its frame in the window.
        func element(_ name: String) async -> (NSObject, CGRect)? {
            for _ in 0..<15 {
                if let found = Self.find(name, in: window) { return found }
                await settle(0.2)
            }
            return nil
        }
        func mouse(_ type: NSEvent.EventType, _ p: CGPoint, post: Bool = false) {
            let event = NSEvent.mouseEvent(
                with: type, location: p, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
            if post { NSApp.postEvent(event, atStart: false) } else { window.sendEvent(event) }
        }
        func key(_ character: String, _ code: UInt16) {
            let event = NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, characters: character,
                charactersIgnoringModifiers: character, isARepeat: false, keyCode: code)!
            if !window.performKeyEquivalent(with: event) { window.sendEvent(event) }
        }
        func show(_ name: String, plate: Int? = nil) async {
            var view = ViewSpec(view: "print", name: name)
            if let plate { view.options["plate"] = .number(Double(plate)) }
            tab.show(view)
            await settle(5)
        }

        // The two-plate file: framed whole, its notices, and its plate picker.
        if let plates = argument("--plates") {
            await show(plates)
            picture("01-plates")
            if let camera = stage?.model.camera, let box = camera.box {
                let corners = (0..<8).compactMap { i in
                    camera.project(SIMD3((i & 1) == 0 ? box.min.x : box.max.x, (i & 2) == 0 ? box.min.y : box.max.y, (i & 4) == 0 ? box.min.z : box.max.z), in: CGSize(width: 1, height: 1))
                }
                let inside = corners.count == 8 && corners.allSatisfy { (0.02...0.98).contains($0.x) && (0.02...0.98).contains($0.y) }
                check(inside, "the whole plate is in view: \(corners.map { String(format: "%.2f,%.2f", $0.x, $0.y) })")
            } else {
                check(false, "the plate has a camera")
            }
            let said = await texts { $0.hasPrefix("The file says") }.first { $0.hasPrefix("The file says") }
            check(said != nil, "the stated total that disagrees with the moves is said: \(said ?? "nothing")")
            check(await element("Plate") != nil, "the plate picker is there")

            key(" ", 49)
            await settle(1.5)
            check(options()["playing"]?.string == "1", "Space plays")
            picture("02-playing")
            key(" ", 49)
            await settle(0.5)
            check(options()["playing"] == nil || options()["playing"]?.string == "0", "Space again pauses")
            _ = try? await stage?.model.command(["do": "seek", "layer": 10])
            await settle(0.5)
            let layer = options()["layer"]?.number ?? 0
            key(String(UnicodeScalar(NSUpArrowFunctionKey)!), 126)
            await settle(0.5)
            check(options()["layer"]?.number == layer + 1, "↑ steps up a layer: \(layer) -> \(options()["layer"]?.number ?? 0)")
            key(String(UnicodeScalar(NSLeftArrowFunctionKey)!), 123)
            key(String(UnicodeScalar(NSLeftArrowFunctionKey)!), 123)
            await settle(0.5)
            check(options()["layer"]?.number == layer - 1, "← steps down a layer: \(layer + 1) -> \(options()["layer"]?.number ?? 0)")

            // Live scrubbing: the timeline dragged, the stage following while the button is held.
            if let (cell, _) = await element("Time"), let slider = (cell as? NSCell)?.controlView {
                let frame = slider.convert(slider.bounds, to: nil)
                let y = frame.midY
                mouse(.leftMouseDown, CGPoint(x: frame.minX + 4, y: y), post: true)
                var seen: Set<Double> = []
                var step = 0
                let timer = Timer(timeInterval: 0.06, repeats: true) { _ in
                    MainActor.assumeIsolated {
                        if let t = options()["time"]?.number { seen.insert(t) }
                        step += 1
                        if step <= 12 {
                            mouse(.leftMouseDragged, CGPoint(x: frame.minX + 4 + (frame.width - 8) * Double(step) / 16, y: y), post: true)
                        } else if step == 13 {
                            mouse(.leftMouseUp, CGPoint(x: frame.minX + 4 + (frame.width - 8) * 12 / 16, y: y), post: true)
                        }
                    }
                }
                RunLoop.main.add(timer, forMode: .common)
                await settle(2)
                timer.invalidate()
                check(seen.count >= 4, "dragging the timeline moves the print while the button is down (\(seen.count) moments seen)")
                picture("03-scrubbed")
            } else {
                check(false, "the timeline is there")
            }

            // Colour by, as VoiceOver presses its segments.
            for (name, key) in [("Speed", "speed"), ("Filament", "filament")] {
                if let (segment, _) = await element(name), let press = segment as? NSAccessibilityProtocol {
                    _ = press.accessibilityPerformPress()
                    await settle(1.5)
                    check(options()["color"]?.string == key, "pressing \(name) colours by \(key): \(options()["color"]?.string ?? "type")")
                    picture("04-\(key)")
                } else {
                    check(false, "Color by offers \(name)")
                }
            }

            await show(plates, plate: 2)
            let second = await summary()
            check(second["plate"]?.number == 2, "the second plate shows: plate \(second["plate"]?.number ?? 0)")
            check(stage?.model.isLoading == false, "and its Loading capsule has cleared")
            picture("05-plate-2")
        }

        if let stale = argument("--stale") {
            await show(stale)
            check(await texts { $0 == "Slice out of date" }.contains("Slice out of date"), "a slice older than its model says so")
            check(await element("Re-slice") != nil, "an outdated plate offers Re-slice")
            picture("06-stale")
        }

        if let unsliced = argument("--unsliced") {
            await show(unsliced)
            check(stage == nil, "a part with no slice shows no stage, and says so (see the picture)")
            picture("07-not-sliced")
        }

        print(failures == 0 ? "every check passed" : "\(failures) checks failed")
        exit(failures == 0 ? 0 : 1)
    }

    /// What VoiceOver reads of an element: its label, title and value, asked for as an
    /// accessibility client asks, and through the protocol a cell answers by.
    private static func words(of object: NSObject) -> [String] {
        let asked = [NSAccessibility.Attribute.description, .title, .value].compactMap { object.accessibilityAttributeValue($0) as? String }
        let element = object as? NSAccessibilityProtocol
        let told = [element?.accessibilityLabel(), element?.accessibilityTitle(), element?.accessibilityValue() as? String].compactMap { $0 }
        return (asked + told).filter { !$0.isEmpty }
    }

    private static func texts(of element: Any, depth: Int = 0) -> [String] {
        guard depth < 48, let object = element as? NSObject else { return [] }
        var out = words(of: object)
        for child in object.accessibilityAttributeValue(.children) as? [Any] ?? [] {
            out += texts(of: child, depth: depth + 1)
        }
        return out
    }

    private static func find(_ name: String, in window: NSWindow) -> (NSObject, CGRect)? {
        func visit(_ element: Any, depth: Int) -> NSObject? {
            guard depth < 48, let object = element as? NSObject else { return nil }
            if words(of: object).contains(name) { return object }
            for child in object.accessibilityAttributeValue(.children) as? [Any] ?? [] {
                if let found = visit(child, depth: depth + 1) { return found }
            }
            return nil
        }
        guard let found = visit(window, depth: 0),
            let position = found.accessibilityAttributeValue(.position) as? NSPoint,
            let size = found.accessibilityAttributeValue(.size) as? NSSize
        else { return nil }
        let top = NSScreen.screens.first?.frame.height ?? 0
        let screen = NSRect(x: position.x, y: top - position.y - size.height, width: size.width, height: size.height)
        return (found, window.convertFromScreen(screen))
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
