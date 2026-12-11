import AppKit
import Engine
import Part3D
import Stage
import SwiftUI

/// `--exercise <folder>`: once the model is on screen, drives the stage with synthesised
/// pointer and key events sent through the window, prints what each did to the view, writes a
/// picture of the window after each step into the folder, and quits.
@MainActor
enum Exercise {
    static var tab: TabModel?

    static func run(into folder: URL) async {
        setvbuf(stdout, nil, _IOLBF, 0)
        try? await Task.sleep(for: .seconds(3))
        guard let window = NSApp.windows.first(where: { $0.isVisible }), let tab else { return fail("no window on screen") }
        AppFrame.host(tab, in: window)
        try? await Task.sleep(for: .seconds(5))
        guard var stage = window.contentView?.first(StageLayerView.self) else { return fail("no stage on screen") }
        var model = stage.model
        var failures = 0
        func check(_ ok: Bool, _ what: String) {
            print(ok ? "ok  " : "FAIL", what)
            if !ok { failures += 1 }
        }
        func state() -> [String: JSONValue] { tab.viewAsItStands.options }
        func number(_ key: String) -> Double? { state()[key]?.number }
        func vector(_ key: String) -> [Double] { state()[key]?.array?.compactMap(\.number) ?? [] }
        func settle(_ seconds: Double = 0.7) async { try? await Task.sleep(for: .seconds(seconds)) }
        func picture(_ name: String) {
            let out = folder.appending(path: name + ".png").path
            let capture = Process()
            capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            capture.arguments = ["-x", "-o", "-l\(window.windowNumber)", out]
            try? capture.run()
            capture.waitUntilExit()
            print("     picture", out)
        }
        var size: CGSize { stage.bounds.size }
        var middle: CGPoint { CGPoint(x: size.width / 2, y: size.height / 2) }
        /// A point of the stage, in the window's coordinates.
        func at(_ p: CGPoint) -> CGPoint { stage.convert(p, to: nil) }
        func mouse(_ type: NSEvent.EventType, _ p: CGPoint, clicks: Int = 1, flags: NSEvent.ModifierFlags = []) {
            let event = NSEvent.mouseEvent(
                with: type, location: at(p), modifierFlags: flags, timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: clicks, pressure: 1)!
            window.sendEvent(event)
        }
        func click(_ p: CGPoint, clicks: Int = 1) {
            mouse(.leftMouseDown, p, clicks: clicks)
            mouse(.leftMouseUp, p, clicks: clicks)
        }
        func drag(_ down: NSEvent.EventType, _ moved: NSEvent.EventType, _ up: NSEvent.EventType, by d: CGSize, flags: NSEvent.ModifierFlags = [], wait: Double = 0.7) async {
            mouse(down, middle, flags: flags)
            for i in 1...10 {
                mouse(moved, CGPoint(x: middle.x + d.width * Double(i) / 10, y: middle.y + d.height * Double(i) / 10), flags: flags)
                try? await Task.sleep(for: .milliseconds(16))
            }
            mouse(up, CGPoint(x: middle.x + d.width, y: middle.y + d.height), flags: flags)
            await settle(wait)
        }
        func scroll(dy: Int32, dx: Int32 = 0, momentum: Bool = false, at p: CGPoint) {
            let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0)!
            event.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
            event.setIntegerValueField(.scrollWheelEventMomentumPhase, value: momentum ? 2 : 0)
            event.setIntegerValueField(.scrollWheelEventScrollPhase, value: momentum ? 0 : 2)
            let screen = window.convertPoint(toScreen: at(p))
            event.location = CGPoint(x: screen.x, y: (NSScreen.screens.first?.frame.height ?? 0) - screen.y)
            stage.scrollWheel(with: NSEvent(cgEvent: event)!)
        }
        func key(_ code: UInt16, _ characters: String) {
            for type in [NSEvent.EventType.keyDown, .keyUp] {
                window.sendEvent(NSEvent.keyEvent(
                    with: type, location: .zero, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: window.windowNumber, context: nil, characters: characters,
                    charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code)!)
            }
        }
        /// The camera as the view holds it: what must not move when it is said to stay.
        func camera() -> [Double] { vector("cam") + vector("target") + [number("distance") ?? 0] }
        /// Whether all of what is shown is in view, with a margin, and fills a fair share of it.
        func framed(_ what: String) {
            guard let camera = model.camera, let box = camera.box else { return check(false, "\(what): the stage has a camera") }
            var lo = CGPoint(x: 1, y: 1), hi = CGPoint(x: 0, y: 0)
            for i in 0..<8 {
                let p = SIMD3((i & 1) == 0 ? box.min.x : box.max.x, (i & 2) == 0 ? box.min.y : box.max.y, (i & 4) == 0 ? box.min.z : box.max.z)
                guard let q = camera.project(p, in: CGSize(width: 1, height: 1)) else { return check(false, "\(what): a corner is behind the camera") }
                lo = CGPoint(x: min(lo.x, q.x), y: min(lo.y, q.y))
                hi = CGPoint(x: max(hi.x, q.x), y: max(hi.y, q.y))
            }
            let inside = lo.x >= 0.04 && lo.y >= 0.04 && hi.x <= 0.96 && hi.y <= 0.96
            let fills = max(hi.x - lo.x, hi.y - lo.y) >= 0.5
            let span = String(format: "x %.2f…%.2f, y %.2f…%.2f", lo.x, hi.x, lo.y, hi.y)
            check(inside && fills, "\(what): all of it in view with a margin, filling the view (\(span))")
        }
        /// Whether the stage is the part of the window clear of the toolbar, sidebar and Details.
        func clear(_ what: String) {
            guard let split = window.contentViewController as? NSSplitViewController else { return check(false, "\(what): the window has columns") }
            let area = stage.convert(stage.bounds, to: nil)
            let side = split.splitViewItems[0], details = split.splitViewItems[2]
            let sideEdge = side.isCollapsed ? 0 : side.viewController.view.convert(side.viewController.view.bounds, to: nil).maxX
            let detailsEdge = details.isCollapsed ? window.frame.width : details.viewController.view.convert(details.viewController.view.bounds, to: nil).minX
            let top = window.contentLayoutRect.maxY
            let ok = area.minX >= sideEdge - 1 && area.maxX <= detailsEdge + 1 && area.maxY <= top + 1 && area.width > 100
            check(ok, "\(what): the stage is the clear area (\(Int(area.minX))…\(Int(area.maxX)) between \(Int(sideEdge)) and \(Int(detailsEdge)), top \(Int(area.maxY)) under \(Int(top)))")
        }

        // An accessibility client reading the whole window, over and over, while the overlays
        // come and go: what crashed when the reads met a view that had gone.
        var walked = 0
        let walker = AccessibilityWalk.keepWalking(window, every: 0.03) { walked = $0 }

        // Clicks on a window that is not key only bring it forward, as they do for a person.
        for _ in 0..<20 where !window.isKeyWindow {
            NSApp.activate(ignoringOtherApps: true)
            window.makeKeyAndOrderFront(nil)
            await settle(0.25)
        }
        print("     the window is key: \(window.isKeyWindow)")
        picture("00-start")
        clear("on first show")
        framed("on first show")
        let unnamed = AccessibilityWalk.unnamed(in: window)
        check(unnamed.isEmpty, "every control VoiceOver reaches has a name (unnamed: \(unnamed))")

        // Untouched, the first framing follows the stage's size.
        if let split = window.contentViewController as? NSSplitViewController {
            split.splitViewItems[2].isCollapsed = true
            await settle(1)
            clear("with Details hidden")
            framed("with Details hidden")
            picture("00-details-hidden")
            split.splitViewItems[2].isCollapsed = false
            await settle(1)
        }
        let cam0 = vector("cam")
        check(cam0.count == 3, "the view has a camera: \(cam0)")

        await drag(.leftMouseDown, .leftMouseDragged, .leftMouseUp, by: CGSize(width: 200, height: 0))
        let cam1 = vector("cam")
        check(cam1 != cam0 && abs((cam1.last ?? 0) - (cam0.last ?? 0)) < 0.02, "a sideways drag orbits about +Z: \(cam0) -> \(cam1)")
        check(tab.current.options["cam"]?.array?.compactMap(\.number) == cam1, "the tab's view follows the orbit")
        picture("02-orbited")

        // A click right after a drag: AppKit may number it as a second click. It selects, and the
        // camera stays.
        await drag(.leftMouseDown, .leftMouseDragged, .leftMouseUp, by: CGSize(width: 60, height: 0), wait: 0.05)
        let dragged = camera()
        click(middle, clicks: 2)
        await settle(2)
        check(tab.pick != nil, "a click after a drag selects: \(tab.pick ?? "nothing")")
        check(camera() == dragged, "and the camera stays: \(dragged) -> \(camera())")
        picture("03-click-after-drag")
        key(53, "\u{1b}")
        await settle(0.5)

        // A plain click on a part selects it; the camera stays.
        window.makeKey()
        let before = camera()
        click(middle)
        await settle(2.5)
        check(tab.pick != nil, "a click selects: \(tab.pick ?? "nothing")")
        check(tab.current.options["pick"] != nil, "the selection goes into the view's pick")
        check(camera() == before, "a click never moves the camera: \(before) -> \(camera())")
        picture("05-selected")

        key(53, "\u{1b}")
        await settle()
        check(tab.pick == nil, "Escape clears the selection")
        check(tab.current.options["pick"] == nil, "and the view's pick")

        // A double-click on empty stage frames everything.
        let empty = CGPoint(x: 6, y: size.height - 6)
        click(empty)
        click(empty, clicks: 2)
        await settle(1.2)
        framed("a double-click on empty stage frames everything")
        picture("06-framed-all")

        var target = vector("target")
        await drag(.leftMouseDown, .leftMouseDragged, .leftMouseUp, by: CGSize(width: 0, height: 120))
        check(vector("cam").last != cam1.last, "an upright drag tilts: \(vector("cam"))")
        target = vector("target")
        await drag(.rightMouseDown, .rightMouseDragged, .rightMouseUp, by: CGSize(width: 150, height: 0))
        check(vector("target") != target, "a right-drag pans: \(target) -> \(vector("target"))")
        target = vector("target")
        await drag(.leftMouseDown, .leftMouseDragged, .leftMouseUp, by: CGSize(width: -150, height: 0), flags: .shift)
        check(vector("target") != target, "a ⇧-drag pans: \(target) -> \(vector("target"))")
        target = vector("target")
        await drag(.otherMouseDown, .otherMouseDragged, .otherMouseUp, by: CGSize(width: 0, height: 80))
        check(vector("target") != target, "a middle-drag pans: \(target) -> \(vector("target"))")

        let far = number("distance") ?? 0
        for _ in 0..<10 { scroll(dy: 8, at: middle) }
        await settle()
        let near = number("distance") ?? 0
        check(near < far, "scrolling zooms in: \(far) -> \(near)")
        for _ in 0..<60 { scroll(dy: 40, momentum: true, at: middle) }
        await settle()
        check(number("distance") == near, "momentum after the fingers lift does not zoom: \(near) -> \(number("distance") ?? 0)")
        for _ in 0..<5 { scroll(dy: 5000, at: middle) }
        await settle()
        let flick = number("distance") ?? 0
        check(flick > near * exp(-1.3), "five huge scroll events zoom at most e^-0.25 each: \(near) -> \(flick)")
        for _ in 0..<15 { scroll(dy: -8, at: middle) }
        await settle()

        UserDefaults.standard.set(true, forKey: Preferences.scrollPans)
        await settle(0.3)
        target = vector("target")
        let held = number("distance")
        for _ in 0..<10 { scroll(dy: 6, dx: 6, at: middle) }
        await settle()
        check(vector("target") != target && number("distance") == held, "with scroll set to pan, two-finger scroll pans")
        UserDefaults.standard.set(false, forKey: Preferences.scrollPans)
        await settle(0.3)

        click(empty)
        click(empty, clicks: 2)
        await settle(1)
        mouse(.mouseMoved, middle)
        await settle(0.8)
        check(model.hoverLabel != nil, "hovering names what a click would pick: \(model.hoverLabel ?? "nothing")")
        picture("04-hover")

        // The floating controls, by their shortcuts and by what VoiceOver sees.
        func shortcut(_ character: String, _ flags: NSEvent.ModifierFlags) {
            let event = NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, characters: character,
                charactersIgnoringModifiers: character, isARepeat: false, keyCode: 0)!
            if !window.performKeyEquivalent(with: event) { window.sendEvent(event) }
        }
        func type(_ text: String) {
            for character in text {
                window.sendEvent(NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: window.windowNumber, context: nil, characters: String(character),
                    charactersIgnoringModifiers: String(character), isARepeat: false, keyCode: 0)!)
            }
        }

        shortcut("x", [.command, .option])
        await settle(1)
        check(tab.current.options["xray"] != nil, "⌥⌘X turns X-ray on")
        picture("09-xray")
        shortcut("x", [.command, .option])
        await settle(0.5)
        check(tab.current.options["xray"] == nil, "and off")

        shortcut("e", [.command, .option])
        await settle(1)
        check(tab.current.options["edges"] == .bool(false), "⌥⌘E turns edges off")
        picture("10-no-edges")
        shortcut("e", [.command, .option])
        await settle(0.5)

        shortcut("r", [.command, .option])
        await settle(1)
        check(tab.current.options["rulers"] != nil, "⌥⌘R shows the rulers")
        picture("11-rulers")
        let rulersCam = vector("cam")
        await drag(.leftMouseDown, .leftMouseDragged, .leftMouseUp, by: CGSize(width: 120, height: 0))
        picture("12-rulers-orbited")
        check(vector("cam") != rulersCam, "the rulers stay on while orbiting")
        shortcut("r", [.command, .option])
        await settle(0.5)

        shortcut("s", [.command, .option])
        await settle(1.5)
        let section0 = tab.current.options["section"]
        check(section0 != nil, "⌥⌘S puts a section through the middle: \(section0.map { "\($0)" } ?? "none")")
        picture("13-section")
        shortcut("s", [.command, .option])
        await settle(0.5)
        check(tab.current.options["section"] == nil, "⌥⌘S again takes the section away")

        shortcut("f", .command)
        await settle(1)
        type("cov")
        await settle(1)
        picture("16-find")
        type("\r")
        await settle(1.5)
        check(tab.pick?.contains("cover") == true, "Find selects what Return chose: \(tab.pick ?? "nothing")")
        picture("17-found")
        key(53, "\u{1b}")
        await settle(0.5)

        func post(_ type: NSEvent.EventType, _ p: CGPoint, clicks: Int = 1) {
            NSApp.postEvent(NSEvent.mouseEvent(
                with: type, location: at(p), modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: clicks, pressure: 1)!, atStart: false)
        }
        // The view cube, top trailing in the stage, seen from the corner view: its top face is
        // above its middle.
        click(empty)
        click(empty, clicks: 2)
        await settle(1)
        let cube = CGPoint(x: size.width - 16 - 57, y: 16 + 57)
        let topFace = CGPoint(x: cube.x, y: cube.y - 26)
        window.makeKey()
        post(.leftMouseDown, topFace)
        post(.leftMouseUp, topFace)
        await settle(1)
        check(vector("cam") == [0, 0, 1], "a click on the cube's top face looks from the top: \(vector("cam"))")
        picture("18-cube-top")
        post(.leftMouseDown, cube)
        post(.leftMouseUp, cube)
        post(.leftMouseDown, cube, clicks: 2)
        post(.leftMouseUp, cube, clicks: 2)
        await settle(1.2)
        check(vector("cam") == [0.5774, -0.5774, 0.5774], "a double-click on the cube goes home: \(vector("cam"))")
        framed("home")

        // What crashed: the whole model shown, a part selected, Escape, a double-click on empty
        // stage, while the window is read.
        for round in 0..<6 {
            click(middle)
            await settle(round.isMultiple(of: 2) ? 0.15 : 1.2)
            mouse(.mouseMoved, CGPoint(x: middle.x + 20, y: middle.y))
            key(53, "\u{1b}")
            await settle(0.05)
            click(empty)
            click(empty, clicks: 2)
            await settle(round.isMultiple(of: 3) ? 0.1 : 0.8)
            shortcut("f", .command)
            await settle(0.2)
            key(53, "\u{1b}")
        }
        await settle(1)
        check(walked > 1000, "the window's accessibility tree was read throughout (\(walked) elements read), and nothing crashed")

        walker.invalidate()

        // Another thing in the tab: framed afresh, with nothing selected, hovered or hidden.
        if let other = CommandLine.arguments.firstIndex(of: "--other").map({ CommandLine.arguments[$0 + 1] }) {
            click(middle)
            await settle(2)
            mouse(.mouseMoved, middle)
            var hiding = tab.current.options
            hiding["hide"] = .array([.string("screw-*")])
            tab.update(options: hiding)
            await drag(.leftMouseDown, .leftMouseDragged, .leftMouseUp, by: CGSize(width: 90, height: 40), wait: 0.1)
            check(model.selection != nil, "before: something is selected")
            let left = camera()
            tab.show(ViewSpec(view: "3d", name: other))
            await settle(3)
            check(model.selection == nil && tab.pick == nil, "another thing starts with nothing selected")
            check(model.hoverLabel == nil, "and nothing named under the pointer")
            check(tab.current.options["hide"] == nil, "and nothing hidden")
            check(camera() != left && vector("cam") == [0.5774, -0.5774, 0.5774], "and is framed afresh: \(vector("cam"))")
            framed("\(other) on first show")
            picture("20-other")

            // Its modes each frame it once, then keep their own camera.
            if let print = CommandLine.arguments.firstIndex(of: "--print").map({ CommandLine.arguments[$0 + 1] }) {
                tab.show(ViewSpec(view: "3d", name: print))
                await settle(3)
                framed("3D of \(print)")
                await drag(.leftMouseDown, .leftMouseDragged, .leftMouseUp, by: CGSize(width: -160, height: 30))
                let turned = vector("cam")
                tab.show(ViewSpec(view: "print", name: print))
                await settle(4)
                let printStage = window.contentView?.first(StageLayerView.self)
                check(printStage !== stage, "Print has a stage of its own")
                check(vector("cam") != turned, "Print starts from its own framing: \(vector("cam"))")
                if let printStage {
                    check(printStage.model.isLoading == false, "and its Loading capsule has cleared")
                }
                picture("21-print")
                let printCam = vector("cam")
                tab.show(ViewSpec(view: "3d", name: print))
                await settle(3)
                check(vector("cam") == turned, "back in 3D, the camera is where it was left: \(turned) -> \(vector("cam"))")
                picture("22-3d-again")
                tab.show(ViewSpec(view: "print", name: print))
                await settle(4)
                check(vector("cam") == printCam, "and Print's is where it was: \(printCam) -> \(vector("cam"))")
            }
            tab.show(ViewSpec(view: "3d", name: other))
            await settle(3)
            if let shown = window.contentView?.first(StageLayerView.self) {
                stage = shown
                model = shown.model
            }
        }

        // `--replace <file in the project>:<file>`: the model changes on disk while it is shown.
        let arguments = CommandLine.arguments
        if let i = arguments.firstIndex(of: "--replace"), i + 1 < arguments.count {
            let parts = arguments[i + 1].split(separator: ":").map(String.init)
            let target = URL(fileURLWithPath: tab.project.root).appending(path: parts[0])
            let cam = vector("cam")
            try? FileManager.default.removeItem(at: target)
            try? FileManager.default.copyItem(at: URL(fileURLWithPath: parts[1]), to: target)
            let request = #"{"op":"project.refresh","project":"\#(tab.project.project)","paths":["\#(target.path)"]}"#
            print("     refresh:", await tab.engine.send(request).prefix(200))
            await settle(4)
            check(vector("cam") == cam, "the camera stays where it was when the file changes: \(cam) -> \(vector("cam"))")
            picture("19-updated")
        }

        // Minimised: no frames are drawn while the window is out of sight.
        window.miniaturize(nil)
        await settle(1.5)
        let drawn = stage.meter.count
        stage.orbit(by: 40)
        await settle(0.5)
        check(stage.meter.count == drawn, "nothing is drawn while the window is hidden (\(stage.meter.count - drawn) frames)")
        window.deminiaturize(nil)
        await settle(1.5)
        check(stage.meter.count > drawn, "drawing resumes when the window is shown")

        // Live resize: the frame follows the window's size in pixels.
        let resized = NSRect(origin: window.frame.origin, size: CGSize(width: 900, height: 700))
        window.setFrame(resized, display: true)
        await settle(1)
        picture("06-resized")
        window.setFrame(NSRect(origin: window.frame.origin, size: CGSize(width: 1200, height: 800)), display: true)
        await settle(0.5)

        // A stage that goes away takes its drawing thread and engine view with it.
        let threads = threadCount()
        weak var gone: StageLayerView?
        do {
            let extra = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 400, height: 300), styleMask: [.titled], backing: .buffered, defer: false)
            extra.isReleasedWhenClosed = false
            extra.contentView = NSHostingView(rootView: Part3DView(tab: tab))
            extra.orderFront(nil)
            await settle(3)
            gone = extra.contentView?.first(StageLayerView.self)
            check(gone != nil && threadCount() > threads, "a second stage runs its own drawing thread")
            extra.contentView = nil
            extra.close()
        }
        await settle(2)
        check(gone == nil, "a closed stage's view is freed")
        check(threadCount() == threads, "its drawing thread ends (\(threads) -> \(threadCount()))")

        print(failures == 0 ? "every check passed" : "\(failures) checks failed")
        exit(failures == 0 ? 0 : 1)
    }

    private static func fail(_ message: String) {
        FileHandle.standardError.write(Data((message + "\n").utf8))
        exit(1)
    }

    /// The drawing threads stages run, by their name.
    private static func threadCount() -> Int {
        var list: thread_act_array_t?
        var count: mach_msg_type_number_t = 0
        guard task_threads(mach_task_self_, &list, &count) == KERN_SUCCESS, let list else { return 0 }
        defer { vm_deallocate(mach_task_self_, vm_address_t(bitPattern: list), vm_size_t(Int(count) * MemoryLayout<thread_t>.stride)) }
        var stages = 0
        for i in 0..<Int(count) {
            var info = thread_extended_info_data_t()
            var size = mach_msg_type_number_t(MemoryLayout<thread_extended_info_data_t>.size / MemoryLayout<integer_t>.size)
            let status = withUnsafeMutablePointer(to: &info) {
                $0.withMemoryRebound(to: integer_t.self, capacity: Int(size)) { thread_info(list[i], thread_flavor_t(THREAD_EXTENDED_INFO), $0, &size) }
            }
            guard status == KERN_SUCCESS else { continue }
            let name = withUnsafeBytes(of: info.pth_name) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
            if name == "bomcad stage" { stages += 1 }
        }
        return stages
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
