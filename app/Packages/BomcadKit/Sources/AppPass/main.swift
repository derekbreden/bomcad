// AppPass: a scripted hands-on pass of the built Mac app, driven from outside it the way a person
// drives it: menus, buttons and window sizes through the accessibility API, the stage by mouse
// events posted through the login session to the app's window (brought to the front first; the
// pointer moves for each click or drag and is put back), links by GetURL Apple events addressed
// to that process.
//
//   swift run -c release AppPass --app <Bomcad.app> --out <folder> [--bomcad <bomcad command>]
//       [--large <project folder>] [--print-press] [--only "step name,step name"]
//
// It launches its own instance of the app with `-ephemeralWindows YES` (no tabs restored, none
// saved), puts the person's clipboard and the agent switch back as they were, never presses
// Print unless `--print-press` is given, and quits the instance by its pid. Each step prints one
// line, `PASS|FAIL|SKIP NN step: why`, and leaves its window captures in the folder. The caller
// must be trusted for accessibility; if it is not, the pass says so and stops.

import AppKit
import ApplicationServices
import Foundation

setvbuf(stdout, nil, _IOLBF, 0)

struct Options {
    var app = URL(fileURLWithPath: "app/build/DerivedData/Build/Products/Release/Bomcad.app")
    var out = URL(fileURLWithPath: "app-pass")
    var bomcad = "target/release/bomcad"
    var large: String?
    var printPress = false
    /// `--only "name,name"`: run only the steps of these names (their numbers stay as in a whole pass).
    var only: Set<String>?

    init(_ arguments: [String]) {
        var rest = arguments.dropFirst().makeIterator()
        while let key = rest.next() {
            switch key {
            case "--app": app = URL(fileURLWithPath: rest.next() ?? "")
            case "--out": out = URL(fileURLWithPath: rest.next() ?? "")
            case "--bomcad": bomcad = rest.next() ?? bomcad
            case "--large": large = rest.next()
            case "--print-press": printPress = true
            case "--only": only = Set((rest.next() ?? "").split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) })
            case "--dump": _ = rest.next()
            default: FileHandle.standardError.write(Data("ignoring \(key)\n".utf8))
            }
        }
        bomcad = URL(fileURLWithPath: bomcad).standardizedFileURL.path
    }
}

let options = Options(CommandLine.arguments)

guard AXIsProcessTrusted() else {
    print("This process is not trusted for accessibility, so it cannot drive the app. Allow the program that runs it in System Settings › Privacy & Security › Accessibility, then run it again.")
    exit(2)
}

try? FileManager.default.createDirectory(at: options.out, withIntermediateDirectories: true)

// What the pass changes outside its own instance, to put back afterwards.
let container = FileManager.default.homeDirectoryForCurrentUser.appending(path: "Library/Containers/com.bomcad.mac.app/Data/Library")
let savedWindows = container.appending(path: "Application Support/Windows.json")
let savedWindowsBytes = try? Data(contentsOf: savedWindows)
let preferences = container.appending(path: "Preferences/com.bomcad.mac.app").path
let agentsWereOn = run("/usr/bin/defaults", ["read", preferences, "agentsOn"]).0.trimmingCharacters(in: .whitespacesAndNewlines) == "1"
let clipboard = NSPasteboard.general.string(forType: .string)

/// The apps Print may hand a sliced file to; when any is already running, Print is not pressed.
let printTargets = ["BambuStudio", "Bambu Studio", "Bambu Connect", "OrcaSlicer", "PrusaSlicer", "SuperSlicer", "UltiMaker Cura", "Cura", "Creality Print", "ElegooSlicer", "AnycubicSlicer"]
let printTargetsRunning = NSWorkspace.shared.runningApplications.compactMap(\.localizedName).filter { printTargets.contains($0) }

/// Whether a window shows `title`: its title, or its title with the project's name after a dash.
func titled(_ window: AX, _ title: String) -> Bool {
    window.title == title || window.title.hasPrefix(title + " – ") || window.title.hasPrefix(title + " - ")
}

/// The pass: each step's outcome, and the app it drives.
final class Pass {
    var driver: Driver
    var step = 0
    var failures = 0
    let started = Date()

    init(driver: Driver) { self.driver = driver }

    var pid: pid_t { driver.pid }

    func report(_ outcome: String, _ name: String, _ why: String) {
        if outcome == "FAIL" { failures += 1 }
        print(String(format: "%@ %02d %@: %@", outcome, step, name, why))
    }

    /// Runs one step: `body` returns PASS, FAIL or SKIP and why.
    func run(_ name: String, _ body: () -> (String, String)) {
        step += 1
        if let only = options.only, !only.contains(name) { return }
        guard driver.running else { return report("FAIL", name, "the app is no longer running") }
        let (outcome, why) = body()
        report(outcome, name, why)
    }

    func capture(_ name: String, _ window: AX? = nil) -> CGImage? {
        driver.capture(window ?? driver.frontWindow, String(format: "%02d-%@", step, name))
    }

    // MARK: What is on screen

    /// The stage of the front window: the view that draws the model.
    func stage(in window: AX? = nil) -> AX? {
        (window ?? driver.frontWindow)?.first { $0.role == kAXImageRole && $0.label == "Model" }
    }

    func element(_ test: (AX) -> Bool) -> AX? { driver.frontWindow?.first(where: test) }

    func button(_ name: String) -> AX? {
        element { ($0.role == kAXButtonRole || $0.role == kAXRadioButtonRole || $0.role == kAXCheckBoxRole || $0.role == kAXMenuButtonRole) && $0.name == name }
    }

    /// The clear area of a window: right of the sidebar, left of Details, below the toolbar and
    /// the tab bar, in screen points.
    func clearArea(_ window: AX) -> CGRect? {
        guard let frame = window.frame else { return nil }
        let all = window.all(depth: 6)
        let (left, right) = columnEdges(window)
        let top = all.filter { $0.role == kAXToolbarRole || $0.role == kAXTabGroupRole }.compactMap { $0.frame?.maxY }.max() ?? frame.minY + 52
        return CGRect(x: left, y: top, width: right - left, height: frame.maxY - top)
    }

    /// The part of the stage in the clear area, in screen points.
    func clearStage(_ window: AX) -> CGRect? {
        guard let whole = stage(in: window)?.frame, let clear = clearArea(window) else { return nil }
        return whole.intersection(clear)
    }

    /// The stage's frame in a capture's pixels, and the capture's scale.
    func inCapture(_ rect: CGRect, window: AX, image: CGImage) -> CGRect {
        guard let frame = window.frame else { return .null }
        let scale = CGFloat(image.width) / frame.width
        return CGRect(x: (rect.minX - frame.minX) * scale, y: (rect.minY - frame.minY) * scale, width: rect.width * scale, height: rect.height * scale)
    }

    /// Whether the stage shows a model: pixels other than the studio in its clear area, away from
    /// the controls along its bottom and the view cube; and whether all of it lies inside.
    func stageDrawn(_ image: CGImage?, window: AX) -> (drawn: Bool, inside: Bool, why: String) {
        guard let image, let stage = stage(in: window), let whole = stage.frame, let clear = clearArea(window), let pixels = Pixels(image) else {
            return (false, false, "no stage on screen")
        }
        let frame = whole.intersection(clear)
        let scale = CGFloat(image.width) / (window.frame?.width ?? 1)
        let area = inCapture(frame, window: window, image: image)

        let probe = area.insetBy(dx: 8 * scale, dy: 8 * scale)
        // What floats over the stage (the view cube, capsules, the dock) is no part of the model.
        let floating = window.all().filter { e in
            e.element != stage.element && [kAXButtonRole, kAXRadioGroupRole, kAXSliderRole, kAXStaticTextRole, kAXMenuButtonRole, kAXCheckBoxRole, kAXImageRole, kAXPopUpButtonRole, kAXGroupRole].contains(e.role)
        }.compactMap(\.frame).filter { frame.insetBy(dx: -2, dy: -2).contains($0) && $0.width * $0.height < frame.width * frame.height * 0.4 }
        let holes = floating.map { inCapture($0, window: window, image: image).insetBy(dx: -10 * scale, dy: -10 * scale) }
        let (count, box) = pixels.drawn(in: probe, except: holes)
        let share = Double(count) / max(1, Double(probe.width * probe.height) / 4)
        guard share > 0.01 else { return (false, false, String(format: "only %.1f%% of the clear area is drawn", share * 100)) }
        let margin = 6 * scale
        let inside = box.minX > probe.minX + margin && box.maxX < probe.maxX - margin && box.minY > probe.minY + margin
        return (true, inside, String(format: "%.0f%% of the clear area drawn, in %.0f×%.0f pt of %.0f×%.0f (clear area at %.0f,%.0f)", share * 100, box.width / scale, box.height / scale, probe.width / scale, probe.height / scale, frame.minX, frame.minY))
    }

    /// A point on the model near the middle of what is drawn, in screen points.
    func modelPoint(_ image: CGImage?, window: AX) -> CGPoint? {
        guard let image, let stage = stage(in: window), let whole = stage.frame, let clear = clearArea(window), let wframe = window.frame, let pixels = Pixels(image) else { return nil }
        let frame = whole.intersection(clear)
        let scale = CGFloat(image.width) / wframe.width
        let area = inCapture(frame, window: window, image: image)
        let middle = CGPoint(x: area.midX, y: area.midY)
        var best: (CGFloat, Int, Int)?
        for y in stride(from: Int(area.minY), to: Int(area.maxY - 110 * scale), by: 6) {
            for x in stride(from: Int(area.minX), to: Int(area.maxX), by: 6) where x < pixels.width && y < pixels.height && !Pixels.slate(pixels.rgb(x, y)) {
                let d = hypot(CGFloat(x) - middle.x, CGFloat(y) - middle.y)
                if best == nil || d < best!.0 { best = (d, x, y) }
            }
        }
        guard let best else { return nil }
        return CGPoint(x: wframe.minX + CGFloat(best.1) / scale, y: wframe.minY + CGFloat(best.2) / scale)
    }

    /// The window whose title is `title`, waiting for it.
    func window(titled title: String, _ seconds: Double = 30) -> AX? {
        var found: AX?
        wait(seconds) {
            // The tab in front when it is the one, else any window that shows it.
            if let front = driver.frontWindow, titled(front, title) {
                found = front
            } else {
                found = driver.ax.windows.first { titled($0, title) }
            }
            return found != nil
        }
        return found
    }

    /// The items of a place's own list: wide rows and buttons in the content column, right of the
    /// sidebar and below the toolbar.
    func contentItems(_ window: AX) -> [(element: AX, name: String)] {
        guard let frame = window.frame else { return [] }
        let all = window.all()
        let left = all.first { $0.role == kAXSplitterRole }?.frame?.minX ?? frame.minX + 280
        return all.compactMap { e in
            guard [kAXRowRole, kAXButtonRole].contains(e.role), let f = e.frame, f.minX >= left - 1, f.minY > frame.minY + 80, f.width > 120, f.height > 20, f.height < 400 else { return nil }
            let words = e.name.isEmpty ? (e.all(depth: 4).dropFirst().lazy.map { $0.text.isEmpty ? $0.name : $0.text }.first { !$0.isEmpty } ?? "") : e.name
            return words.isEmpty ? nil : (e, words)
        }.sorted { ($0.element.role == kAXRowRole ? 0 : 1) < ($1.element.role == kAXRowRole ? 0 : 1) }
    }

    /// Details' column: the inspector's text, as the accessibility API gives it.
    func detailsText(_ window: AX) -> [String] {
        window.all().filter { $0.role == kAXStaticTextRole || $0.role == kAXTextAreaRole }.map { $0.text.isEmpty ? $0.name : $0.text }
    }

    /// Where the content column starts and ends: right of the sidebar's column and left of
    /// Details', which the split view's narrower columns are (the content runs under both).
    func columnEdges(_ window: AX) -> (left: CGFloat, right: CGFloat) {
        guard let frame = window.frame,
            let split = window.children.first(where: { $0.role == kAXSplitGroupRole })
        else { return (window.frame?.minX ?? 0, window.frame?.maxX ?? 0) }
        let columns = split.children.filter { $0.role == kAXGroupRole }.compactMap(\.frame).filter { $0.width < frame.width * 0.6 && $0.width > 20 }
        let left = columns.filter { $0.minX <= frame.minX + 1 }.map(\.maxX).max() ?? frame.minX
        // Details' column, or its scrolling list when the split view names no column for it.
        let details = split.all(depth: 6).filter { $0.role == kAXScrollAreaRole }.compactMap(\.frame).filter { $0.minX > frame.midX && $0.height > 200 }.map(\.minX)
        let right = (columns.filter { $0.maxX >= frame.maxX - 1 && $0.minX > frame.midX }.map(\.minX) + details).min() ?? frame.maxX
        return (left, right)
    }

    /// Whether the front window shows its sidebar and Details.
    func columns() -> (sidebar: Bool, details: Bool) {
        guard let window = driver.frontWindow, let frame = window.frame else { return (false, false) }
        let (left, right) = columnEdges(window)
        return (left > frame.minX + 60, right < frame.maxX - 60)
    }

    func setDetails(shown: Bool) {
        if columns().details != shown { pressMenu(pid, ["View", "Show Details"]) }
        pause(0.8)
    }

    func setSidebar(shown: Bool) {
        if columns().sidebar != shown { pressMenu(pid, ["View", "Show Sidebar"]) }
        pause(0.8)
    }
}

guard let driver = try? Driver(app: options.app, arguments: ["-ephemeralWindows", "YES", "-ApplePersistenceIgnoreState", "YES"], out: options.out) else {
    print("FAIL 00 launch: the app at \(options.app.path) could not be started")
    exit(1)
}
let pass = Pass(driver: driver)

// `--dump <link>`: shows the link and prints the front window's tree, to see what a step can find.
if let index = CommandLine.arguments.firstIndex(of: "--dump"), index + 1 < CommandLine.arguments.count {
    pause(8)
    pressMenu(pass.pid, ["File", "Open the Sample"])
    pause(5)
    driver.open(link: CommandLine.arguments[index + 1])
    pause(6)
    func dump(_ e: AX, _ depth: Int) {
        guard depth < 30 else { return }
        let f = e.frame.map { "\(Int($0.minX)),\(Int($0.minY)) \(Int($0.width))×\(Int($0.height))" } ?? ""
        print(String(repeating: " ", count: depth) + "\(e.role) “\(e.name)” \(e.text.prefix(50)) [\(f)]")
        for c in e.children { dump(c, depth + 1) }
    }
    if let w = driver.frontWindow { dump(w, 0) }
    driver.quit()
    if let savedWindowsBytes { try? savedWindowsBytes.write(to: savedWindows) }
    exit(0)
}

/// Puts back what the pass changed and quits its instance.
func finish() -> Never {
    driver.quit()
    if let savedWindowsBytes { try? savedWindowsBytes.write(to: savedWindows) } else { try? FileManager.default.removeItem(at: savedWindows) }
    _ = run("/usr/bin/defaults", ["write", preferences, "agentsOn", "-bool", agentsWereOn ? "YES" : "NO"])
    NSPasteboard.general.clearContents()
    if let clipboard { NSPasteboard.general.setString(clipboard, forType: .string) }
    print("\(pass.step) steps, \(pass.failures) failed, in \(Int(Date().timeIntervalSince(pass.started))) s; captures in \(options.out.path)")
    exit(pass.failures == 0 ? 0 : 1)
}
appUnderTest = driver.pid
signal(SIGINT) { _ in
    kill(appUnderTest, SIGTERM)
    exit(130)
}

// MARK: 1. Welcome

var projectWindow: AX?
pass.run("welcome") {
    guard let welcome = pass.window(titled: "Welcome to Bomcad", 20) else {
        pressMenu(pass.pid, ["File", "Open the Sample"])
        projectWindow = pass.window(titled: "Pump mount", 30)
        return ("FAIL", "no welcome window within 20 s (windows: \(driver.ax.windows.map(\.title))); opened the sample from the File menu")
    }
    driver.activate()
    _ = pass.capture("welcome", welcome)
    guard let open = welcome.first(where: { $0.role == kAXButtonRole && ($0.name.hasPrefix("Open the Sample") || $0.title.hasPrefix("Open the Sample")) }) ?? nil else {
        return ("FAIL", "no Open the Sample button; buttons: \(welcome.all().filter { $0.role == kAXButtonRole }.map(\.name))")
    }
    open.press()
    guard let window = pass.window(titled: "Pump mount", 30) else { return ("FAIL", "the sample did not open within 30 s") }
    projectWindow = window
    return ("PASS", "Open the Sample opened “Pump mount”")
}

let sampleRoot = container.appending(path: "Caches/Engine/sample/pump-mount").path
func link(_ body: String) -> String { "bomcad:\(body)\(body.contains("?") ? "&" : "?")in=\(sampleRoot)" }

/// Shows `body` in the sample by a link, and returns the window titled `title`.
func show(_ body: String, titled title: String) -> AX? {
    driver.open(link: link(body))
    let window = pass.window(titled: title, 30)
    pause(2)
    return window
}

// MARK: 2. The assembly in 3D

pass.run("assembly in 3D") {
    guard show("3d/PM-0001", titled: "Pump mount") != nil, let window = driver.frontWindow else { return ("FAIL", "the assembly's tab did not open") }
    pass.setSidebar(shown: true)
    pass.setDetails(shown: true)
    var image: CGImage?
    var seen = (drawn: false, inside: false, why: "")
    wait(30) {
        image = pass.capture("assembly", window)
        seen = pass.stageDrawn(image, window: window)
        return seen.drawn
    }
    guard seen.drawn else { return ("FAIL", "the stage is not drawn: \(seen.why)") }
    return (seen.inside ? "PASS" : "FAIL", seen.inside ? "drawn and framed whole: \(seen.why)" : "drawn but runs out of the clear area: \(seen.why)")
}

// MARK: 3. Select on the stage, Details, and an outside read

var selectedSolid: String?
pass.run("select a part") {
    guard let window = driver.frontWindow, let image = pass.capture("before-click", window), let point = pass.modelPoint(image, window: window) else {
        return ("FAIL", "no model point to click")
    }
    driver.activate()
    driver.click(point)
    if !wait(3, { pass.button("Copy Pick") != nil }) {
        // A click on a window that is not key only brings it forward: click once more.
        driver.click(point)
    }
    guard wait(5, { pass.button("Copy Pick") != nil }) else {
        let front = NSWorkspace.shared.frontmostApplication?.processIdentifier == pass.pid
        return ("FAIL", "no selection capsule after clicks at \(Int(point.x)),\(Int(point.y)) (the app is \(front ? "" : "not ")frontmost)")
    }
    pause(1.5)
    _ = pass.capture("selected", window)
    let capsule = window.all().first { $0.role == kAXStaticTextRole && !$0.text.isEmpty && $0.frame.map { f in abs(f.midX - (pass.button("Copy Pick")?.frame?.midX ?? 0)) < 400 } == true }
    let texts = pass.detailsText(window)
    let pick = texts.first { $0.hasPrefix("file:") || $0.contains("solid: ") }
    selectedSolid = pick.flatMap { $0.split(separator: "\n").first { $0.hasPrefix("solid: ") }.map { String($0.dropFirst(7)) } }
    let count = AX.readWhole(pass.pid)
    pause(1)
    guard driver.running else { return ("FAIL", "the app quit while its accessibility tree was read (\(count) elements)") }
    guard pick != nil else { return ("FAIL", "Details does not show the pick (capsule: \(capsule?.text ?? "?")); read \(count) elements and the app is still running") }
    return ("PASS", "selected \(selectedSolid ?? "?"), Details shows its pick; \(count) elements read from outside and the app is still running")
}

// MARK: 4. Copy Pick

var copiedPick: String?
pass.run("Copy Pick") {
    NSPasteboard.general.clearContents()
    guard pressMenu(pass.pid, ["Edit", "Copy Pick"]) else { return ("FAIL", "Edit › Copy Pick is not enabled") }
    pause(0.5)
    guard let text = NSPasteboard.general.string(forType: .string), !text.isEmpty else { return ("FAIL", "the clipboard is empty") }
    copiedPick = text
    let (read, status) = run(options.bomcad, ["--root", sampleRoot, "--no-daemon", "pick", "read", "--json", text])
    guard status == 0, let reply = try? JSONSerialization.jsonObject(with: Data(read.utf8)) as? [String: Any] else {
        return ("FAIL", "bomcad pick read refused it (exit \(status)): \(text.replacingOccurrences(of: "\n", with: " | "))")
    }
    let said = String(data: try! JSONSerialization.data(withJSONObject: reply), encoding: .utf8) ?? ""
    let solid = selectedSolid ?? ""
    guard solid.isEmpty || said.contains("\"\(solid)\"") else { return ("FAIL", "the pick reads to something other than \(solid): \(said.prefix(200))") }
    return ("PASS", "the clipboard pick reads back to \(solid.isEmpty ? "a solid" : solid): \(text.replacingOccurrences(of: "\n", with: " | "))")
}

// MARK: 5. Face mode on the bracket's upright

pass.run("face pick") {
    guard let window = show("3d/PM-0003?camera=right", titled: "Bracket") else { return ("FAIL", "the bracket's tab did not open") }
    guard let face = pass.button("Face") else { return ("FAIL", "no Face mode button") }
    face.press()
    pause(0.5)
    guard let frame = pass.clearStage(window) else { return ("FAIL", "no stage") }
    driver.activate()
    driver.click(CGPoint(x: frame.midX, y: frame.midY - 40))
    pause(1.5)
    _ = pass.capture("face", window)
    NSPasteboard.general.clearContents()
    pressMenu(pass.pid, ["Edit", "Copy Pick"])
    pause(0.4)
    let text = NSPasteboard.general.string(forType: .string) ?? ""
    pass.button("Part")?.press()
    guard !text.isEmpty else { return ("FAIL", "nothing selected by a Face click on the upright") }
    let lines = text.split(separator: "\n").filter { !$0.hasPrefix("file:") && !$0.hasPrefix("sources:") }
    let kind = lines.contains { $0.hasPrefix("face:") } ? "a face" : "no face line"
    return (kind == "a face" ? "PASS" : "FAIL", "\(kind); Copy Pick wrote: \(lines.joined(separator: " | "))")
}

// MARK: 6. Copy Link and open it

pass.run("Copy Link") {
    guard let window = show("3d/PM-0001", titled: "Pump mount"), let image = pass.capture("link-source", window), let point = pass.modelPoint(image, window: window) else {
        return ("FAIL", "the assembly's tab is not drawn")
    }
    driver.activate()
    driver.click(point)
    pause(1)
    NSPasteboard.general.clearContents()
    guard pressMenu(pass.pid, ["Edit", "Copy Link"]) else { return ("FAIL", "Edit › Copy Link is not enabled") }
    pause(1)
    guard let copied = NSPasteboard.general.string(forType: .string), copied.contains("#3d/") || copied.hasPrefix("bomcad:3d/") else {
        return ("FAIL", "the clipboard holds no 3D link")
    }
    let before = driver.windowList().count
    // A new tab of its own: the link is shown after the tab it came from is closed.
    pressMenu(pass.pid, ["File", "Close"])
    pause(1)
    driver.open(link: copied)
    var opened: AX?
    wait(20) {
        opened = driver.ax.windows.first { titled($0, "Pump mount") }
        return opened != nil
    }
    guard let opened else { return ("FAIL", "the link opened no tab") }
    pause(2.5)
    _ = pass.capture("link-opened", opened)
    let lit = pass.button("Copy Pick") != nil
    let picked = copied.contains("pick=")
    return (lit || !picked ? "PASS" : "FAIL", "the link (\(picked ? "with" : "without") a pick) opened “Pump mount” (\(before) → \(driver.windowList().count) windows); the selection is \(lit ? "lit" : "not lit")")
}

// MARK: 7. Print and Fit

pass.run("Print mode") {
    guard let window = show("print/PM-0003", titled: "Bracket") else { return ("FAIL", "the bracket's Print tab did not open") }
    pause(3)
    guard let stage = pass.clearStage(window) else { return ("FAIL", "no stage") }
    let play = pass.button("Play")
    let slider = pass.element { $0.role == kAXSliderRole && $0.name == "Time" }
    let rail = pass.element { $0.role == kAXSliderRole && $0.name == "Layer" }
    let print = pass.element { ($0.role == kAXMenuButtonRole || $0.role == kAXButtonRole || $0.role == kAXPopUpButtonRole) && $0.name == "Print" }
    _ = pass.capture("print", window)
    var outside: [String] = []
    for (name, e) in [("Play", play), ("timeline", slider), ("layer slider", rail), ("Print button", print)] {
        guard let f = e?.frame else { outside.append("\(name) missing"); continue }
        if !stage.insetBy(dx: -1, dy: -1).contains(f) { outside.append("\(name) outside the clear area") }
    }
    play?.press()
    pause(1)
    let time = { pass.element { $0.role == kAXSliderRole && $0.name == "Time" }?.number ?? 0 }
    let start = time()
    pause(2)
    let later = time()
    pass.button("Pause")?.press()
    var said = "Play moved the time \(Int(start)) → \(Int(later)) s"
    said += "; the Print button is there (pressed only in the Print press step)"
    guard outside.isEmpty else { return ("FAIL", outside.joined(separator: ", ") + "; " + said) }
    return (later > start ? "PASS" : "FAIL", said)
}

pass.run("Fit mode") {
    guard show("fit/pump-on-bracket", titled: "Pump bolted to the bracket") != nil, let window = driver.frontWindow else { return ("FAIL", "the fit's tab did not open") }
    var image: CGImage?
    var seen = (drawn: false, inside: false, why: "")
    wait(20) {
        image = pass.capture("fit", window)
        seen = pass.stageDrawn(image, window: window)
        return seen.drawn && pass.element { $0.role == kAXStaticTextRole && ["Fits", "Too tight", "Too loose", "Cuts in"].contains($0.text) } != nil
    }
    let verdict = pass.element { $0.role == kAXStaticTextRole && ["Fits", "Too tight", "Too loose", "Cuts in", "Could not measure"].contains($0.text) }?.text
    guard seen.drawn else { return ("FAIL", "the stage is not drawn: \(seen.why)") }
    guard let verdict else { return ("FAIL", "no readout verdict; \(seen.why)") }
    return (seen.inside ? "PASS" : "FAIL", "readout says “\(verdict)”; \(seen.inside ? "both parts whole" : "parts run out of the clear area"): \(seen.why)")
}

// MARK: 8. Checks, Changes and Guides

let project = (try? JSONSerialization.jsonObject(with: Data(run(options.bomcad, ["--no-daemon", "project", "--json", sampleRoot]).0.utf8)) as? [String: Any]) ?? [:]
let counts = ((project["result"] as? [String: Any])?["counts"] as? [String: Any]) ?? [:]
let standing = ((project["result"] as? [String: Any])?["standing"] as? [String: Any]) ?? [:]
for (place, key, opens) in [("Checks", "rules", "check/"), ("Changes", "changes", "change/"), ("Guides", "guides", "guide/")] {
    pass.run(place) {
        guard pressMenu(pass.pid, ["Go", place]) else { return ("FAIL", "Go › \(place) is not enabled") }
        pause(2.5)
        guard let window = driver.frontWindow else { return ("FAIL", "no window") }
        _ = pass.capture(place.lowercased(), window)
        let rows = pass.contentItems(window)
        let names = rows.map(\.name)
        let expected: Int
        let shown: Int
        switch key {
        case "rules":
            expected = (standing["checks"] as? Int) ?? -1
            let summary = window.all().map { $0.text.isEmpty ? $0.name : $0.text }.first { $0.contains("check") && $0.rangeOfCharacter(from: .decimalDigits) != nil } ?? ""
            shown = Int(summary.components(separatedBy: CharacterSet.decimalDigits.inverted).first { !$0.isEmpty } ?? "") ?? -1
        case "changes":
            expected = (counts[key] as? Int) ?? -1
            shown = names.filter { !$0.contains("Just now") }.count
        default:
            expected = (counts[key] as? Int) ?? -1
            shown = rows.count
        }
        var said = "the engine counts \(expected), the page shows \(shown)"
        if shown != expected { return ("FAIL", said + "; items: \(names.prefix(6))") }
        // An item, not the list's summary or a section's heading.
        let items = rows.filter { item in
            !item.name.contains("Just now") && (item.element.frame?.height ?? 0) >= 40
                && !item.element.all(depth: 4).contains { $0.name == "Run Again" }
        }
        if let (row, rowName) = items.first ?? rows.first {
            let titleBefore = driver.frontWindow?.title
            if !row.press(), let f = row.frame {
                driver.activate()
                driver.click(CGPoint(x: f.midX, y: f.midY))
                if driver.frontWindow?.title == titleBefore { pause(0.3); driver.click(CGPoint(x: f.midX, y: f.midY), clicks: 2) }
            }
            pause(2)
            said += "; opening “\(rowName.prefix(40))” shows “\(driver.frontWindow?.title ?? "?")”"
            if driver.frontWindow?.title == titleBefore { return ("FAIL", said + " (nothing opened)") }
            _ = pass.capture(place.lowercased() + "-item", driver.frontWindow)
        } else {
            return ("FAIL", said + "; no item to open")
        }
        _ = opens
        return ("PASS", said)
    }
}

// MARK: 9. Window sizes

pass.run("window sizes") {
    guard let window = show("3d/PM-0001", titled: "Pump mount") else { return ("FAIL", "the assembly's tab did not open") }
    var problems: [String] = []
    var seen: [String] = []
    for (label, size) in [("smallest", CGSize(width: 100, height: 100)), ("900x600", CGSize(width: 900, height: 600)), ("1100x700", CGSize(width: 1100, height: 700)), ("1600x1000", CGSize(width: 1600, height: 1000))] {
        window.setPosition(CGPoint(x: 40, y: 60))
        window.setSize(size)
        for sidebar in [true, false] {
            for details in [true, false] {
                pass.setSidebar(shown: sidebar)
                pass.setDetails(shown: details)
                pause(2)
                let name = "\(label)-\(sidebar ? "sidebar" : "nosidebar")-\(details ? "details" : "nodetails")"
                let image = pass.capture(name, window)
                let drawn = pass.stageDrawn(image, window: window)
                let actual = window.frame.map { "\(Int($0.width))×\(Int($0.height))" } ?? "?"
                if !drawn.drawn { problems.append("\(name) (\(actual)): stage not drawn") }
                if let stage = pass.clearStage(window) {
                    let controls = window.all().filter { [kAXRadioButtonRole, kAXSliderRole].contains($0.role) && ["Part", "Face", "Edge"].contains($0.name) }
                    for c in controls where c.frame.map({ !stage.insetBy(dx: -1, dy: -1).contains($0) }) == true {
                        problems.append("\(name): \(c.name) outside the clear area")
                    }
                }
                seen.append("\(name) \(actual)")
            }
        }
    }
    window.setSize(CGSize(width: 1280, height: 800))
    pass.setSidebar(shown: true)
    pass.setDetails(shown: true)
    return (problems.isEmpty ? "PASS" : "FAIL", problems.isEmpty ? "drawn and inside at \(seen.count) sizes" : problems.joined(separator: "; "))
}

// MARK: 10. Settings

pass.run("Settings and Agents") {
    guard pressMenu(pass.pid, ["Bomcad", "Settings…"]) else { return ("FAIL", "Bomcad › Settings… is not enabled") }
    guard let settings = pass.window(titled: "General", 10) ?? driver.ax.windows.first(where: { ["General", "Printing", "Agents"].contains($0.title) }) else {
        return ("FAIL", "no Settings window")
    }
    var said: [String] = []
    for pane in ["General", "Printing", "Agents"] {
        let tab = settings.first { $0.role == kAXButtonRole && $0.name == pane } ?? settings.first { $0.name == pane && $0.role != kAXWindowRole }
        tab?.press()
        pause(1)
        _ = pass.capture("settings-\(pane.lowercased())", settings)
        said.append(pane)
    }
    guard let toggle = settings.first(where: { $0.role == kAXCheckBoxRole }) else { return ("FAIL", "no agent switch in Agents") }
    let wasOn = (toggle.number ?? 0) != 0
    if !wasOn { toggle.press() }
    var line: String?
    wait(10) {
        line = settings.all().map(\.text).first { $0.contains("127.0.0.1:") && $0.contains("Bearer ") }
        return line != nil
    }
    _ = pass.capture("settings-agents-on", settings)
    defer {
        if !wasOn { settings.first(where: { $0.role == kAXCheckBoxRole })?.press(); pause(1) }
    }
    guard let line,
        let portRange = line.range(of: #"127\.0\.0\.1:(\d+)"#, options: .regularExpression),
        let tokenRange = line.range(of: #"Bearer [0-9a-f]+"#, options: .regularExpression)
    else { return ("FAIL", "the connection turned on but no setup line holds a port and token") }
    let port = line[portRange].split(separator: ":").last.map(String.init) ?? ""
    let token = String(line[tokenRange].dropFirst(7))
    func post(_ bearer: String?) -> Int {
        var request = URLRequest(url: URL(string: "http://127.0.0.1:\(port)/mcp")!)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue("application/json, text/event-stream", forHTTPHeaderField: "Accept")
        if let bearer { request.setValue("Bearer \(bearer)", forHTTPHeaderField: "Authorization") }
        request.httpBody = Data(#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"app-pass","version":"1"}}}"#.utf8)
        var status = -1
        let done = DispatchSemaphore(value: 0)
        URLSession.shared.dataTask(with: request) { _, response, _ in
            status = (response as? HTTPURLResponse)?.statusCode ?? -1
            done.signal()
        }.resume()
        _ = done.wait(timeout: .now() + 10)
        return status
    }
    let with = post(token)
    let without = post(nil)
    let ok = with == 200 && without == 401
    return (ok ? "PASS" : "FAIL", "panes \(said.joined(separator: ", ")) shown; with the token the connection answered \(with), without it \(without); the switch goes back \(wasOn ? "on" : "off")")
}
if let settings = driver.ax.windows.first(where: { ["General", "Printing", "Agents"].contains($0.title) }) {
    settings.first { $0.subrole == kAXCloseButtonSubrole }?.press()
}

// MARK: 11. Light and dark

pass.run("light and dark") {
    var said: [String] = []
    for appearance in ["light", "dark"] {
        guard let other = try? Driver(app: options.app, arguments: ["-ephemeralWindows", "YES", "-ApplePersistenceIgnoreState", "YES", "-appearance", appearance], out: options.out) else {
            return ("FAIL", "a \(appearance) instance could not be started")
        }
        defer { other.quit() }
        wait(20) { other.ax.windows.contains { titled($0, "Welcome to Bomcad") } }
        // A fresh instance holds no access to any folder but the sample it carries.
        pressMenu(other.pid, ["File", "Open the Sample"])
        wait(30) { other.ax.windows.contains { titled($0, "Pump mount") } }
        other.open(link: link("3d/PM-0001"))
        var window: AX?
        wait(30) {
            window = other.ax.windows.first { titled($0, "Pump mount") }
            return window != nil
        }
        guard let window else { return ("FAIL", "the \(appearance) instance did not open the sample by link") }
        pause(4)
        _ = other.capture(window, String(format: "%02d-%@", pass.step, appearance))
        said.append(appearance)
    }
    return ("PASS", "captured in \(said.joined(separator: " and ")) (look at the pictures; nothing here judges them)")
}

// MARK: 12. A large project

pass.run("large project") {
    guard let folder = options.large else { return ("SKIP", "no --large folder given") }
    wait(20) { !driver.ax.windows.isEmpty }
    pause(2)
    var refused: [String] = []
    var window: AX?
    // The assembly by its name without an extension, as the lead's link names it, then by its file.
    for name in ["hardware/manifold-layout/enclosure-assembly", "hardware/manifold-layout/enclosure-assembly.step.mesh"] {
        driver.open(link: "bomcad:3d/\(name)?in=\(folder)")
        var chooser: AX?
        window = nil
        wait(30) {
            chooser = driver.ax.windows.first { $0.subrole == kAXDialogSubrole || $0.title.contains("Choose") || $0.title == "Open" }
            // The file's tab, or the tab of the part whose model it is.
            let shows = { (w: AX) in w.title.contains("enclosure-assembly") || (name.hasSuffix(".mesh") && w.title.contains("Home Soda Machine")) }
            window = driver.frontWindow.flatMap { shows($0) ? $0 : nil } ?? driver.ax.windows.first(where: shows)
            return window != nil || chooser != nil
        }
        if let chooser {
            chooser.first { $0.role == kAXButtonRole && $0.name == "Cancel" }?.press()
            return ("SKIP", "the app asked for the folder, so it holds no access to it")
        }
        guard let shown = window else { return ("FAIL", "the link opened no tab within 30 s (windows: \(driver.ax.windows.map(\.title)))") }
        pause(3)
        if let said = shown.all().first(where: { $0.role == kAXStaticTextRole && $0.text.hasPrefix("Couldn't show") }) {
            let why = shown.all().filter { $0.role == kAXStaticTextRole }.map(\.text).first { $0.contains("no part or file") } ?? said.text
            refused.append("3d/\(name): \(why)")
            _ = pass.capture("large-refused", shown)
            window = nil
            continue
        }
        break
    }
    guard let window else { return ("FAIL", refused.joined(separator: "; ")) }
    var seen = (drawn: false, inside: false, why: "")
    let loaded = wait(180) {
        seen = pass.stageDrawn(pass.capture("large", window), window: window)
        return seen.drawn
    }
    guard loaded, let stage = pass.clearStage(window) else { return ("FAIL", "the model was not drawn within 3 minutes: \(seen.why)") }
    driver.activate()
    driver.drag(from: CGPoint(x: stage.midX, y: stage.midY), by: CGSize(width: 120, height: 30))
    pause(1.5)
    let image = pass.capture("large-orbited", window)
    if let point = pass.modelPoint(image, window: window) { driver.click(point) }
    pause(2)
    let selected = pass.button("Copy Pick") != nil
    let count = AX.readWhole(pass.pid)
    _ = pass.capture("large-selected", window)
    guard driver.running else { return ("FAIL", "the app quit while its tree was read") }
    let refusedFirst = refused.isEmpty ? "" : "refused first: \(refused.joined(separator: "; ")); then "
    return (selected && refused.isEmpty ? "PASS" : "FAIL", "\(refusedFirst)“\(window.title)”: \(seen.why); orbited; \(selected ? "a click selected" : "a click selected nothing"); \(count) elements read; \(driver.footprint())")
}

// MARK: 13. The whole loop: a copy of the sample, changed by its script as an agent would

pass.run("whole loop") {
    let folder = options.out.appending(path: "loop")
    try? FileManager.default.removeItem(at: folder)
    try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    let copy = folder.appending(path: "pump-mount")
    var said: [String] = []
    // Save a Copy of the Sample… from the sample's window, through its save panel.
    _ = show("3d/PM-0001", titled: "Pump mount")
    guard pressMenu(pass.pid, ["File", "Save a Copy of the Sample…"]) else { return ("SKIP", "File › Save a Copy of the Sample… is not in this build") }
    var panel: AX?
    wait(10) {
        panel = driver.ax.windows.first { w in w.all(depth: 12).contains { $0.role == kAXButtonRole && $0.name == "Save" } }
        return panel != nil
    }
    guard let panel else { return ("FAIL", "no save panel appeared") }
    _ = pass.capture("loop-panel", panel)
    panel.first { $0.role == kAXTextFieldRole }?.set(kAXValueAttribute, "pump-mount" as CFString)
    // Go to the folder: ⇧⌘G, the folder's path, Return.
    driver.activate()
    driver.key(5, [.maskCommand, .maskShift])
    pause(1)
    let fields = panel.all(depth: 14).filter { $0.role == kAXTextFieldRole || $0.role == kAXComboBoxRole }
    guard let goTo = fields.last(where: { $0.text != "pump-mount" }) ?? fields.last else { return ("FAIL", "the save panel's go-to field did not appear") }
    goTo.set(kAXValueAttribute, folder.path as CFString)
    driver.key(36)
    pause(1.5)
    let sampleWindows = Set(driver.windowList().map(\.number))
    guard let save = panel.first(where: { $0.role == kAXButtonRole && $0.name == "Save" }), save.press() else { return ("FAIL", "Save could not be pressed") }
    guard wait(20, { FileManager.default.fileExists(atPath: copy.appending(path: "pump_mount.py").path) }) else {
        _ = pass.capture("loop-panel-after", panel)
        return ("FAIL", "the copy did not appear in \(folder.path)")
    }
    said.append("saved a copy through the panel")
    // Its assembly in a tab of its own.
    // The copy opens in a window of its own; the sample's stay as they were.
    guard wait(20, { driver.windowList().contains { !sampleWindows.contains($0.number) } }) else { return ("FAIL", "the copy did not open in a window") }
    driver.open(link: "bomcad:3d/PM-0001?in=\(copy.path)")
    var copyWindow: AX?
    wait(30) {
        driver.activate()
        copyWindow = driver.frontWindow.flatMap { w in titled(w, "Pump mount") && driver.number(of: w).map { !sampleWindows.contains($0) } == true ? w : nil }
        return copyWindow != nil
    }
    pause(3)
    guard let window = copyWindow, pass.stageDrawn(pass.capture("loop-copy", window), window: window).drawn else {
        return ("FAIL", "the copy's assembly is not drawn in the copy's own window")
    }
    pause(2)
    let cube = window.first { $0.label == "View cube" }?.frame
    let before = Pixels(pass.capture("loop-before-edit", window))
    // The agent's change: a 6 mm foot, rebuilt by the script.
    let script = copy.appending(path: "pump_mount.py")
    guard var text = try? String(contentsOf: script, encoding: .utf8), text.contains("FOOT_T = 4.0") else { return ("FAIL", "the copy's script holds no FOOT_T = 4.0") }
    text = text.replacingOccurrences(of: "FOOT_T = 4.0", with: "FOOT_T = 6.0")
    try? text.write(to: script, atomically: true, encoding: .utf8)
    let rebuild = Process()
    rebuild.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
    rebuild.arguments = ["-I", "pump_mount.py"]
    rebuild.currentDirectoryURL = copy
    try? rebuild.run()
    rebuild.waitUntilExit()
    said.append("python3 pump_mount.py exited \(rebuild.terminationStatus)")
    guard wait(30, { window.all().contains { $0.name.contains("Updated just now") || $0.text.contains("Updated just now") } }) else {
        _ = pass.capture("loop-no-update", window)
        return ("FAIL", said.joined(separator: "; ") + "; no “Updated just now” within 30 s")
    }
    let after = Pixels(pass.capture("loop-updated", window))
    // The camera stays: the view cube looks the same before and after.
    if let cube, let before, let after, let wframe = window.frame {
        let scale = CGFloat(before.width) / wframe.width
        var diff = 0, n = 0
        for y in stride(from: Int((cube.minY - wframe.minY) * scale), to: Int((cube.maxY - wframe.minY) * scale), by: 3) {
            for x in stride(from: Int((cube.minX - wframe.minX) * scale), to: Int((cube.maxX - wframe.minX) * scale), by: 3) where x < before.width && y < before.height {
                let (a, b) = (before.rgb(x, y), after.rgb(x, y))
                diff += abs(a.0 - b.0) + abs(a.1 - b.1) + abs(a.2 - b.2)
                n += 1
            }
        }
        let mean = Double(diff) / Double(max(n, 1))
        said.append(mean < 12 ? "the camera stayed (view cube differs by \(Int(mean)))" : "the camera moved (view cube differs by \(Int(mean)))")
    } else {
        said.append("no view cube to compare the camera by")
    }
    // Compare, each mode, the wipe dragged, Flip held.
    guard let compare = pass.button("Compare") else { return ("FAIL", said.joined(separator: "; ") + "; no Compare beside “Updated just now”") }
    compare.press()
    pause(2)
    _ = pass.capture("loop-compare", window)
    var missing: [String] = []
    for mode in ["Wipe", "Difference", "Flip"] {
        guard let button = pass.button(mode) else { missing.append(mode); continue }
        button.press()
        pause(2)
        _ = pass.capture("loop-compare-\(mode.lowercased())", window)
        if mode == "Wipe", let knob = pass.element({ $0.label == "Wipe" && $0.role != kAXRadioButtonRole }), let f = knob.frame {
            let reading = { (e: AX?) in e.map { $0.text.isEmpty ? ($0.string("AXValueDescription") ?? "") : $0.text } ?? "?" }
            let was = reading(knob)
            driver.activate()
            driver.drag(from: CGPoint(x: f.midX, y: f.midY), by: CGSize(width: 120, height: 0))
            pause(1.5)
            _ = pass.capture("loop-wipe-dragged", window)
            let moved = pass.element({ $0.label == "Wipe" && $0.role != kAXRadioButtonRole })
            let shift = Int((moved?.frame?.midX ?? f.midX) - f.midX)
            said.append("the wipe knob moved \(shift) pt (“\(was)” → “\(reading(moved))”)")
            if shift < 60 { missing.append("a wipe that follows a drag") }
        }
        if mode == "Flip", let flip = pass.element({ $0.label.hasPrefix("Showing the") }), let f = flip.frame {
            driver.activate()
            var held = ""
            driver.hold(CGPoint(x: f.midX, y: f.midY), for: 1) {
                held = pass.element({ $0.label.hasPrefix("Showing the") })?.label ?? "?"
                _ = pass.capture("loop-flip-held", window)
            }
            said.append("held, Flip said “\(held)”")
        }
    }
    // What accessibility can see of the capsule and the tools under it.
    let stage = pass.clearStage(window) ?? .null
    let controls = window.all().filter { [kAXButtonRole, kAXRadioButtonRole, kAXCheckBoxRole, kAXSliderRole, kAXMenuButtonRole].contains($0.role) && $0.frame.map { stage.contains($0) } == true }
    let unnamed = controls.filter { $0.name.isEmpty }.count
    said.append("controls on the stage: " + controls.map { $0.name.isEmpty ? "(\($0.role), no name)" : $0.name }.joined(separator: ", "))
    if !missing.isEmpty { said.append("modes missing: \(missing.joined(separator: ", "))") }
    pass.button("Done")?.press()
    pause(1.5)
    let plain = pass.button("Wipe") == nil && pass.button("Done") == nil
    _ = pass.capture("loop-done", window)
    said.append(plain ? "Done returned to the plain view" : "Done left the compare controls")
    // The Changes place and the print check.
    pressMenu(pass.pid, ["Go", "Changes"])
    pause(2.5)
    let changes = pass.contentItems(driver.frontWindow ?? window).map(\.name)
    _ = pass.capture("loop-changes", driver.frontWindow)
    let changed = changes.contains { $0.contains("Just now") }
    said.append(changed ? "Changes lists “\(changes.first { $0.contains("Just now") }!.prefix(60))”" : "Changes lists nothing changed just now")
    pressMenu(pass.pid, ["Go", "Checks"])
    var printCheck: String?
    wait(30) {
        printCheck = pass.contentItems(driver.frontWindow ?? window).map(\.name).first { $0.lowercased().contains("print") && $0.hasPrefix("Fails") }
        return printCheck != nil
    }
    _ = pass.capture("loop-checks", driver.frontWindow)
    said.append(printCheck.map { "the print check: “\($0)”" } ?? "the print check has not failed")
    let ok = changed && printCheck != nil && plain && missing.isEmpty && unnamed == 0 && said.contains { $0.hasPrefix("the camera stayed") }
    return (ok ? "PASS" : "FAIL", said.joined(separator: "; "))
}

// MARK: 14. Print press

pass.run("Print press") {
    guard options.printPress else { return ("SKIP", "no --print-press") }
    guard printTargetsRunning.isEmpty else { return ("SKIP", "\(printTargetsRunning.joined(separator: ", ")) was already running when the pass began") }
    guard let window = show("print/PM-0003", titled: "Bracket") else { return ("FAIL", "the bracket's Print tab did not open") }
    pause(3)
    guard let print = pass.element({ ($0.role == kAXMenuButtonRole || $0.role == kAXButtonRole || $0.role == kAXPopUpButtonRole) && $0.name == "Print" }) else {
        return ("FAIL", "no Print button")
    }
    // What the button's menu offers, read and closed without choosing.
    AXUIElementPerformAction(print.element, kAXShowMenuAction as CFString)
    pause(1)
    let offered = driver.ax.all(depth: 8).filter { $0.role == kAXMenuItemRole && !$0.title.isEmpty }.map(\.title)
    driver.key(53)
    pause(0.5)
    let before = Set(NSWorkspace.shared.runningApplications.map(\.processIdentifier))
    print.press()
    var started: NSRunningApplication?
    wait(20) {
        started = NSWorkspace.shared.runningApplications.first { !before.contains($0.processIdentifier) && $0.activationPolicy == .regular }
        return started != nil
    }
    guard let started else { return ("FAIL", "the menu offered \(offered); pressing Print started no app") }
    let pid = started.processIdentifier
    pause(8)
    let args = run("/bin/ps", ["-o", "args=", "-p", "\(pid)"]).0.trimmingCharacters(in: .whitespacesAndNewlines)
    let files = run("/usr/sbin/lsof", ["-p", "\(pid)"]).0.split(separator: "\n").filter { $0.contains(".gcode.3mf") }.map { String($0.split(separator: " ").last ?? "") }
    let titles = (CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []).filter { $0[kCGWindowOwnerPID as String] as? Int32 == pid }
    if let number = titles.first?[kCGWindowNumber as String] as? Int {
        _ = run("/usr/sbin/screencapture", ["-x", "-o", "-l\(number)", options.out.appending(path: String(format: "%02d-print-target.png", pass.step)).path])
    }
    let names = titles.compactMap { $0[kCGWindowName as String] as? String }.filter { !$0.isEmpty }
    kill(pid, SIGTERM)
    _ = window
    let handed = !files.isEmpty || args.contains(".gcode.3mf") || names.contains { $0.contains("bracket") }
    return (handed ? "PASS" : "FAIL", "the menu offered \(offered); Print started \(started.localizedName ?? "?") (pid \(pid)); args “\(args.suffix(120))”; open sliced files \(files); windows \(names); quit by pid")
}

finish()
