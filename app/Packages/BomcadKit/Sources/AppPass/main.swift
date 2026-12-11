// AppPass: a scripted hands-on pass of the built Mac app, driven from outside it the way a person
// drives it: menus, buttons and window sizes through the accessibility API, the stage by mouse
// events posted through the login session to the app's window (brought to the front first; the
// pointer moves for each click or drag and is put back), links by GetURL Apple events addressed
// to that process.
//
//   swift run -c release AppPass --app <Bomcad.app> --out <folder> [--bomcad <bomcad command>]
//       [--large <project folder>] [--print-press | --print-press-in "<app name>"]
//       [--agent-check "<command>"] [--only "step name,step name"]
//
// It launches its own instance of the app with `-ephemeralWindows YES` (no tabs restored, none
// saved), puts the person's clipboard and the agent switch back as they were, and quits the
// instance by its pid. Print is pressed only when asked: `--print-press` presses the button
// itself, `--print-press-in` chooses "Open in <app name>" from its menu; neither presses while
// the app it would hand the file to is already running, and the app a press starts is quit by
// its pid. `--agent-check` runs a command while the agent connection is on, with the
// connection's address, token and the sample's folder in its environment alone. Each step prints one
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
    var printPressIn: String?
    var agentCheck: String?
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
            case "--print-press-in": printPressIn = rest.next()
            case "--agent-check": agentCheck = rest.next()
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
        let withheld = driver.withheld
        let (outcome, why) = body()
        let lost = driver.withheld - withheld
        report(outcome, name, why + (lost > 0 ? " [\(lost) mouse or key events withheld: another app held the front]" : ""))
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
            for x in stride(from: Int(area.minX), to: Int(area.maxX), by: 6) where x < pixels.width && y < pixels.height && !Pixels.backdrop(pixels.rgb(x, y)) {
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
    /// `within`, when given, is the list to read (cheaper than the whole window); `edges`, the
    /// content column's, so a long list's pages are read without measuring the window again.
    func contentItems(_ window: AX, within list: AX? = nil, edges: (left: CGFloat, right: CGFloat, top: CGFloat)? = nil) -> [(element: AX, name: String)] {
        guard let frame = window.frame else { return [] }
        let all = (list ?? window).all()
        let (left, right, top) = edges ?? { let (l, r) = columnEdges(window); return (l, r, clearArea(window)?.minY ?? frame.minY + 80) }()

        // Rows and tiles of the content column (not the sidebar's, not Details'), each once: an
        // element inside one already taken (a row's own button) is that item again.
        let found: [(element: AX, name: String)] = all.compactMap { e in
            guard [kAXRowRole, kAXButtonRole].contains(e.role), let f = e.frame, f.minX >= left - 1, f.maxX <= right + 1, f.minY >= top - 1,
                f.width > 120, f.height >= 36, f.height < 400
            else { return nil }
            // Its name and value together tell two items with one title apart.
            let said = { (x: AX) in [x.name, x.text].filter { !$0.isEmpty }.joined(separator: ", ") }
            let words = e.name.isEmpty ? (e.all(depth: 4).dropFirst().lazy.map(said).first { !$0.isEmpty } ?? "") : said(e)
            return words.isEmpty ? nil : (e, words)
        }.sorted { ($0.element.role == kAXRowRole ? 0 : 1) < ($1.element.role == kAXRowRole ? 0 : 1) }
        var kept: [(element: AX, name: String)] = []
        for item in found {
            guard let f = item.element.frame else { continue }
            if kept.contains(where: { $0.element.frame.map { $0.insetBy(dx: -1, dy: -1).contains(f) } == true }) { continue }
            kept.append(item)
        }
        return kept.sorted { ($0.element.frame?.minY ?? 0, $0.element.frame?.minX ?? 0) < ($1.element.frame?.minY ?? 0, $1.element.frame?.minX ?? 0) }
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
    if let w = driver.frontWindow {
        dump(w, 0)
        print("content items:", pass.contentItems(w).map(\.name), "columns:", pass.columnEdges(w))
    }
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

/// One MCP tool call over the app's loopback connection, as an agent app makes it after the
/// handshake: the answer's text, or what went wrong.
func mcpCall(port: String, token: String, tool: String, arguments: [String: Any]) -> String {
    func post(_ body: [String: Any], session: String?) -> (Int, [String: Any], String?) {
        var request = URLRequest(url: URL(string: "http://127.0.0.1:\(port)/mcp")!)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue("application/json, text/event-stream", forHTTPHeaderField: "Accept")
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        if let session {
            request.setValue(session, forHTTPHeaderField: "Mcp-Session-Id")
            request.setValue("2025-06-18", forHTTPHeaderField: "MCP-Protocol-Version")
        }
        request.httpBody = try? JSONSerialization.data(withJSONObject: body)
        var result: (Int, [String: Any], String?) = (-1, [:], nil)
        let done = DispatchSemaphore(value: 0)
        URLSession.shared.dataTask(with: request) { data, response, _ in
            let http = response as? HTTPURLResponse
            result = (http?.statusCode ?? -1, (data.flatMap { try? JSONSerialization.jsonObject(with: $0) } as? [String: Any]) ?? [:], http?.value(forHTTPHeaderField: "Mcp-Session-Id"))
            done.signal()
        }.resume()
        _ = done.wait(timeout: .now() + 30)
        return result
    }
    let (status, _, session) = post(["jsonrpc": "2.0", "id": 1, "method": "initialize", "params": ["protocolVersion": "2025-06-18", "capabilities": [:], "clientInfo": ["name": "app-pass", "version": "1"]]], session: nil)
    guard status == 200, let session else { return "the handshake answered \(status)" }
    _ = post(["jsonrpc": "2.0", "method": "notifications/initialized"], session: session)
    let (called, reply, _) = post(["jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": ["name": tool, "arguments": arguments]], session: session)
    let result = reply["result"] as? [String: Any]
    let text = (result?["content"] as? [[String: Any]] ?? []).compactMap { $0["text"] as? String }.joined(separator: " ")
    if !text.isEmpty { return (result?["isError"] as? Bool == true ? "an error: " : "") + text }
    return "status \(called): \((reply["error"] as? [String: Any])?["message"] as? String ?? "no text")"
}

/// The engine's answer to a `bomcad` command with `--json`: its result.
func engine(_ arguments: [String]) -> [String: Any] {
    let (text, _) = run(options.bomcad, ["--no-daemon"] + arguments)
    let reply = ((try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any]) ?? [:]
    return reply["result"] as? [String: Any] ?? reply
}

/// The parts of a project, as the sidebar lists them: name, title, views and marks.
func parts(of root: String) -> [[String: Any]] {
    (engine(["--root", root, "parts", "--json"])["sections"] as? [[String: Any]] ?? []).flatMap { $0["items"] as? [[String: Any]] ?? [] }
}

/// Whether every sidebar tile of a part with a model that is on screen shows its picture rather
/// than the placeholder, within `seconds`.
func sidebarPictures(_ window: AX, root: String, within seconds: Double = 3) -> (ok: Bool, said: String) {
    let modelled = Set(parts(of: root).filter { ($0["views"] as? [String] ?? []).contains("3d") }.compactMap { $0["title"] as? String })
    var placeholders: [String] = []
    var pictures = 0
    let deadline = Date().addingTimeInterval(seconds)
    repeat {
        placeholders = []
        pictures = 0
        guard let frame = window.frame, let image = driver.capture(window, String(format: "%02d-pictures", pass.step)), let pixels = Pixels(image),
            let list = window.all(depth: 6).first(where: { $0.role == kAXScrollAreaRole && ($0.frame?.minX ?? 0) <= frame.minX + 1 })?.frame
        else { return (false, "no sidebar list") }
        let scale = CGFloat(image.width) / frame.width
        let tiles = list.isEmpty ? [] : window.all(depth: 8).filter { $0.role == kAXButtonRole && modelled.contains($0.name) && $0.frame.map { list.contains($0) } == true }
        for tile in tiles {
            guard let f = tile.frame else { continue }
            let picture: CGRect
            if f.height < 72 {
                picture = CGRect(x: (f.minX - frame.minX + 8) * scale, y: (f.midY - frame.minY - 16) * scale, width: 42 * scale, height: 32 * scale)
            } else {
                picture = CGRect(x: (f.minX - frame.minX + 4) * scale, y: (f.minY - frame.minY + 4) * scale, width: (f.width - 8) * scale, height: (f.width * 0.75 - 8) * scale)
            }
            if pixels.varied(in: picture) > 0.06 { pictures += 1 } else { placeholders.append(tile.name) }
        }
        if placeholders.isEmpty && pictures > 0 { break }
        pause(0.5)
    } while Date() < deadline
    let said = "\(pictures) tiles on screen show their picture" + (placeholders.isEmpty ? "" : "; still a placeholder after \(Int(seconds)) s: \(placeholders.joined(separator: ", "))")
    return (placeholders.isEmpty && pictures > 0, said)
}

/// A place's page against the engine's count of it, and one of its items opened.
func placeStep(_ place: String, counted expected: Int, onDisk: Int? = nil) -> (String, String) {
    guard pressMenu(pass.pid, ["Go", place]) else { return ("FAIL", "Go › \(place) is not enabled") }
    pause(2.5)
    guard let window = driver.frontWindow else { return ("FAIL", "no window") }
    // Long lists show only the rows on screen: scroll the content through and gather them all.
    var rows = pass.contentItems(window)
    wait(8) {
        rows = pass.contentItems(window)
        return place == "Checks" || !rows.isEmpty
    }
    _ = pass.capture(place.lowercased(), window)
    var names = rows.map(\.name)
    let (left, right) = pass.columnEdges(window)
    let list = window.all(depth: 8).filter { $0.role == kAXScrollAreaRole && ($0.frame.map { $0.minX >= left - 1 && $0.maxX <= right + 1 } ?? false) }
        .max { ($0.frame?.height ?? 0) < ($1.frame?.height ?? 0) }
    if let list, let bar = list.value(kAXVerticalScrollBarAttribute).map({ AX(element: $0 as! AXUIElement) }), (bar.frame?.height ?? 0) > 0 {
        // Each item once, by its words under the shelf heading above it (a heading scrolled
        // away carries over from the page before), so equal titles on two shelves count twice.
        let edges = (left, right, pass.clearArea(window)?.minY ?? 0)
        bar.set(kAXValueAttribute, NSNumber(value: 0))
        pause(0.3)
        names = []
        // Covers with one title on one shelf are told apart only by how many show at once.
        var most: [String: Int] = [:]
        var shelf = ""
        for step in 0...250 {
            if step > 0 {
                bar.set(kAXValueAttribute, NSNumber(value: Double(step) / 250))
                pause(0.25)
            }
            let headings = list.all().filter { $0.role == "AXHeading" }.compactMap { h in h.frame.map { (h.name.isEmpty ? h.text : h.name, $0.minY) } }.sorted { $0.1 < $1.1 }
            let items = pass.contentItems(window, within: list, edges: edges)
            var current = shelf
            var here: [String: Int] = [:]
            for item in items {
                let y = item.element.frame?.minY ?? 0
                current = headings.last { $0.1 <= y }?.0 ?? shelf
                let key = current + " › " + item.name
                here[key, default: 0] += 1
                if here[key]! > most[key, default: 0] {
                    most[key] = here[key]!
                    names.append(item.name)
                }
            }
            if let last = headings.last?.0 { shelf = last } else { shelf = current }
        }
        bar.set(kAXValueAttribute, NSNumber(value: 0))
        pause(0.5)
        rows = pass.contentItems(window)
    }
    let shown: Int
    switch place {
    case "Checks":
        // “All 8 checks pass.” or “24 checks fail; the other 94 pass.”: every count it names.
        let summary = window.all().map { $0.text.isEmpty ? $0.name : $0.text }.first { $0.contains("check") && $0.rangeOfCharacter(from: .decimalDigits) != nil } ?? ""
        let numbers = summary.components(separatedBy: CharacterSet.decimalDigits.inverted).compactMap { Int($0) }
        shown = numbers.isEmpty ? -1 : numbers.reduce(0, +)
    case "Changes":
        shown = names.filter { !$0.contains("Just now") }.count
    default:
        shown = names.count
    }
    var said = "the engine counts \(expected), the page shows \(shown)"
    // Items with the same words (covers of one title on one shelf) read alike to accessibility,
    // so a list that holds some can be counted only up to them.
    let alike = names.count - Set(names).count
    if shown != expected && !(alike > 0 && shown < expected) {
        return ("FAIL", said + "; items: \(names.prefix(6))")
    }
    if shown != expected {
        said += " (\(alike) items read the same as another, so \(expected - shown) more may be among them: an accessibility client cannot tell equal covers apart)"
    }
    if let onDisk {
        // Model files changed on disk come first, as "Just now", each with its two pictures.
        let fresh = rows.filter { $0.name.contains("Just now") }
        said += "; \(fresh.count) changed on disk (\(onDisk) model files changed)"
        if fresh.count != onDisk { return ("FAIL", said) }
        if let image = pass.capture(place.lowercased() + "-on-disk", window), let pixels = Pixels(image), let frame = window.frame {
            let scale = CGFloat(image.width) / frame.width
            let flat = fresh.filter { row in
                guard let f = row.element.frame else { return true }
                let thumbs = CGRect(x: (f.minX - frame.minX + 8) * scale, y: (f.minY - frame.minY + 8) * scale, width: (f.height - 16) * 1.33 * 2 * scale, height: (f.height - 16) * scale)
                return pixels.varied(in: thumbs) < 0.04
            }
            if !flat.isEmpty { return ("FAIL", said + "; shown with a placeholder: \(flat.map { $0.name.prefix(40) })") }
        }
    }
    // An item, not the list's summary or a section's heading.
    let items = rows.filter { item in
        !item.name.contains("Just now") && (item.element.frame?.height ?? 0) >= 40
            && !item.element.all(depth: 4).contains { $0.name == "Run Again" }
    }
    guard let (row, rowName) = items.first ?? rows.first else { return ("FAIL", said + "; no item to open") }
    let titleBefore = driver.frontWindow?.title
    if !row.press(), let f = row.frame {
        driver.click(CGPoint(x: f.midX, y: f.midY))
        if driver.frontWindow?.title == titleBefore { pause(0.3); driver.click(CGPoint(x: f.midX, y: f.midY), clicks: 2) }
    }
    pause(2)
    said += "; opening “\(rowName.prefix(40))” shows “\(driver.frontWindow?.title ?? "?")”"
    if driver.frontWindow?.title == titleBefore { return ("FAIL", said + " (nothing opened)") }
    _ = pass.capture(place.lowercased() + "-item", driver.frontWindow)
    return ("PASS", said)
}

/// The engine's counts of a project's checks, changes and guides.
func placeCounts(_ root: String) -> [(String, Int)] {
    let project = engine(["project", "--json", root])
    let counts = project["counts"] as? [String: Any] ?? [:]
    let standing = project["standing"] as? [String: Any] ?? [:]
    return [("Checks", standing["checks"] as? Int ?? -1), ("Changes", counts["changes"] as? Int ?? -1), ("Guides", counts["guides"] as? Int ?? -1)]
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
    let pictures = sidebarPictures(window, root: sampleRoot)
    let ok = seen.inside && pictures.ok
    return (ok ? "PASS" : "FAIL", (seen.inside ? "drawn and framed whole: \(seen.why)" : "drawn but runs out of the clear area: \(seen.why)") + "; sidebar: \(pictures.said)")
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

for (place, expected) in placeCounts(sampleRoot) {
    pass.run(place) { placeStep(place, counted: expected) }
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

pass.run("Details at the smallest size") {
    guard let window = show("3d/PM-0001", titled: "Pump mount") else { return ("FAIL", "the assembly's tab did not open") }
    window.setPosition(CGPoint(x: 40, y: 60))
    window.setSize(CGSize(width: 100, height: 100))
    pass.setSidebar(shown: true)
    if pass.columns().details { pressMenu(pass.pid, ["View", "Show Details"]); pause(1) }
    guard let details = pass.button("Inspector") ?? pass.button("Details") else { return ("FAIL", "no Details button in the toolbar") }
    details.press()
    pause(1.5)
    _ = pass.capture("smallest-details", window)
    let size = window.frame.map { "\(Int($0.width))×\(Int($0.height))" } ?? "?"
    let (sidebar, shown) = pass.columns()
    let inside = window.frame.map { frame in
        window.all(depth: 8).contains { $0.role == kAXScrollAreaRole && ($0.frame.map { $0.minX > frame.midX && frame.contains($0) && $0.width > 100 } ?? false) }
    } ?? false
    window.setSize(CGSize(width: 1280, height: 800))
    pass.setSidebar(shown: true)
    pass.setDetails(shown: true)
    let ok = shown && inside && sidebar
    return (ok ? "PASS" : "FAIL", "at \(size) with the sidebar \(sidebar ? "shown" : "hidden"), the Details button (named “\(details.name)”) \(shown && inside ? "shows Details inside the window" : "leaves Details off screen")")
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
    var ok = with == 200 && without == 401
    var lines = ["panes \(said.joined(separator: ", ")) shown; with the token the connection answered \(with), without it \(without)"]
    // A folder the person has not opened in Bomcad: the agent is told what to do.
    let stranger = options.out.appending(path: "not-opened")
    try? FileManager.default.createDirectory(at: stranger, withIntermediateDirectories: true)
    let answer = mcpCall(port: port, token: token, tool: "project", arguments: ["project": stranger.path])
    lines.append("a project call on a folder not opened in Bomcad answered: “\(answer)”")
    if let command = options.agentCheck {
        let check = Process()
        check.executableURL = URL(fileURLWithPath: "/bin/sh")
        check.arguments = ["-c", command]
        var environment = ProcessInfo.processInfo.environment
        environment["BOMCAD_MCP_URL"] = "http://127.0.0.1:\(port)/mcp"
        environment["BOMCAD_MCP_TOKEN"] = token
        environment["BOMCAD_CHECK_PROJECT"] = sampleRoot
        check.environment = environment
        let out = Pipe()
        check.standardOutput = out
        check.standardError = out
        try? check.run()
        let text = String(decoding: out.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self).replacingOccurrences(of: token, with: "<token>")
        check.waitUntilExit()
        lines.append("the agent check exited \(check.terminationStatus):\n    " + text.split(separator: "\n").joined(separator: "\n    "))
        if check.terminationStatus != 0 { ok = false }
    }
    lines.append("the switch goes back \(wasOn ? "on" : "off")")
    return (ok ? "PASS" : "FAIL", lines.joined(separator: "; "))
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
    let project = engine(["project", "--json", folder])
    let projectName = project["name"] as? String ?? URL(fileURLWithPath: folder).lastPathComponent
    // The project's own main view: the scene its bomcad.toml names when that file is there, else
    // its first product.
    let toml = (try? String(contentsOfFile: folder + "/bomcad.toml", encoding: .utf8)) ?? ""
    func value(_ key: String, in text: Substring) -> String? {
        text.split(separator: "\n").first { $0.trimmingCharacters(in: .whitespaces).hasPrefix(key + " ") || $0.trimmingCharacters(in: .whitespaces).hasPrefix(key + "=") }
            .flatMap { $0.split(separator: "=", maxSplits: 1).last }.map { $0.trimmingCharacters(in: CharacterSet(charactersIn: " \"")) }
    }
    let sceneAlias = value("scene", in: toml[...])
    let scenePath = sceneAlias.flatMap { alias in toml.range(of: "[scenes]").flatMap { value(alias, in: toml[$0.upperBound...]) } }
    let all = parts(of: folder)
    let name: String
    var said: [String] = []
    if let scenePath, FileManager.default.fileExists(atPath: folder + "/" + scenePath) {
        name = scenePath
        said.append("the scene bomcad.toml names, \(scenePath)")
    } else if let first = all.first?["name"] as? String {
        name = first
        said.append("the first product, \(first)" + (scenePath.map { " (the scene bomcad.toml names, \($0), is not on disk)" } ?? ""))
    } else {
        return ("FAIL", "the engine lists no parts in \(folder)")
    }
    wait(20) { !driver.ax.windows.isEmpty }
    pause(2)
    let encoded = name.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? name
    func open(_ body: String) -> AX? {
        driver.open(link: "bomcad:\(body)\(body.contains("?") ? "&" : "?")in=\(folder)")
        var window: AX?
        var chooser: AX?
        wait(40) {
            chooser = driver.ax.windows.first { $0.subrole == kAXDialogSubrole || $0.title.contains("Choose") || $0.title == "Open" }
            window = driver.frontWindow.flatMap { $0.title.hasSuffix(projectName) ? $0 : nil }
            return window != nil || chooser != nil
        }
        if let chooser { chooser.first { $0.role == kAXButtonRole && $0.name == "Cancel" }?.press(); return nil }
        return window
    }
    guard let window = open("3d/\(encoded)") else { return ("SKIP", "the app holds no access to \(folder) (it asked for the folder) or opened no tab") }
    var seen = (drawn: false, inside: false, why: "")
    guard wait(180, {
        seen = pass.stageDrawn(pass.capture("large", window), window: window)
        return seen.drawn
    }), let stage = pass.clearStage(window) else { return ("FAIL", said.joined(separator: "; ") + "; not drawn within 3 minutes: \(seen.why)") }
    said.append("“\(window.title)” drawn: \(seen.why)")
    var ok = true
    driver.drag(from: CGPoint(x: stage.midX, y: stage.midY), by: CGSize(width: 120, height: 30))
    pause(1.5)
    let image = pass.capture("large-orbited", window)
    if let point = pass.modelPoint(image, window: window) { driver.click(point) }
    pause(2)
    let selected = pass.button("Copy Pick") != nil
    let count = AX.readWhole(pass.pid)
    _ = pass.capture("large-selected", window)
    guard driver.running else { return ("FAIL", said.joined(separator: "; ") + "; the app quit while its tree was read") }
    said.append("orbited; \(selected ? "a click selected" : "a click selected nothing"); \(count) elements read")
    if !selected { ok = false }
    let pictures = sidebarPictures(window, root: folder)
    said.append("sidebar: \(pictures.said)")
    if !pictures.ok { ok = false }
    // The first part with a print, in Print, its layer moved.
    if let printed = all.first(where: { ($0["marks"] as? [String: Any])?["print"] as? Bool == true })?["name"] as? String,
        let printWindow = open("print/\(printed.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? printed)")
    {
        var drawn = (drawn: false, inside: false, why: "")
        wait(120) {
            drawn = pass.stageDrawn(pass.capture("large-print", printWindow), window: printWindow)
            return drawn.drawn && pass.element({ $0.role == kAXSliderRole && $0.name == "Layer" }) != nil
        }
        let layer = pass.element { $0.role == kAXSliderRole && $0.name == "Layer" }
        let from = layer?.number ?? -1
        layer?.set(kAXValueAttribute, NSNumber(value: max(1, (from / 2).rounded())))
        pause(1.5)
        let to = pass.element { $0.role == kAXSliderRole && $0.name == "Layer" }?.number ?? from
        _ = pass.capture("large-print-layer", printWindow)
        said.append("\(printed) in Print: \(drawn.drawn ? "drawn" : "not drawn"), layer \(Int(from)) → \(Int(to))")
        if !drawn.drawn || to == from { ok = false }
    } else {
        said.append("no part with a print opened in Print")
        ok = false
    }
    for (place, expected) in placeCounts(folder) {
        let (outcome, why) = placeStep(place, counted: expected)
        said.append("\(place): \(why)")
        if outcome != "PASS" { ok = false }
    }
    let footprint = driver.footprint()
    // The same view in light and in dark.
    for appearance in ["light", "dark"] {
        guard let other = try? Driver(app: options.app, arguments: ["-ephemeralWindows", "YES", "-ApplePersistenceIgnoreState", "YES", "-appearance", appearance], out: options.out) else { continue }
        defer { other.quit() }
        wait(20) { !other.ax.windows.isEmpty }
        pause(2)
        other.open(link: "bomcad:3d/\(encoded)?in=\(folder)")
        var shown: AX?
        wait(40) {
            shown = other.frontWindow.flatMap { $0.title.hasSuffix(projectName) ? $0 : nil }
            return shown != nil
        }
        guard let shown else { said.append("the \(appearance) instance opened no tab"); ok = false; continue }
        let lit = wait(180) {
            Pixels(other.capture(shown, String(format: "%02d-large-%@", pass.step, appearance))).map { _ in pass.stageDrawn(other.capture(shown, String(format: "%02d-large-%@", pass.step, appearance)), window: shown).drawn } ?? false
        }
        said.append("\(appearance): \(lit ? "captured" : "not drawn")")
    }
    said.append(footprint)
    return (ok ? "PASS" : "FAIL", said.joined(separator: "; "))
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
    // Return takes the folder; another app taking the front can swallow it, so it is pressed
    // again until the go-to field has gone.
    AXUIElementPerformAction(goTo.element, kAXConfirmAction as CFString)
    for _ in 0..<5 {
        pause(1)
        if !panel.all(depth: 14).contains(where: { ($0.role == kAXTextFieldRole || $0.role == kAXComboBoxRole) && $0.text == folder.path }) { break }
        driver.activate()
        driver.key(36)
    }
    pause(1)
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
    let edited = Date()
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
    // Every part's picture, drawn again for the changed models.
    pressMenu(pass.pid, ["Go", "Parts"])
    pause(1)
    let pictures = sidebarPictures(driver.frontWindow ?? window, root: copy.path)
    said.append("sidebar after the change: \(pictures.said)")
    // The Changes place: the model files the script wrote, each with its pictures.
    let models = ["mesh", "stl", "glb", "gltf", "obj", "3mf", "step", "stp"]
    let written = (FileManager.default.enumerator(at: copy, includingPropertiesForKeys: [.contentModificationDateKey])?.allObjects as? [URL] ?? []).filter { url in
        models.contains(url.pathExtension.lowercased()) && !url.path.contains("/prints/") && !url.lastPathComponent.hasSuffix(".gcode.3mf")
            && ((try? url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast) >= edited.addingTimeInterval(-1)
    }
    let recorded = placeCounts(copy.path).first { $0.0 == "Changes" }?.1 ?? -1
    let changes = placeStep("Changes", counted: recorded, onDisk: written.count)
    let changed = changes.0 == "PASS"
    said.append("Changes: \(changes.1)")
    pressMenu(pass.pid, ["Go", "Checks"])
    var printCheck: String?
    wait(90) {
        printCheck = pass.contentItems(driver.frontWindow ?? window).map(\.name).first { $0.lowercased().contains("print") && $0.hasPrefix("Fails") }
        return printCheck != nil
    }
    _ = pass.capture("loop-checks", driver.frontWindow)
    said.append(printCheck.map { "the print check: “\($0)”" } ?? "the print check has not failed")
    let ok = changed && pictures.ok && printCheck != nil && plain && missing.isEmpty && unnamed == 0 && said.contains { $0.hasPrefix("the camera stayed") }
    return (ok ? "PASS" : "FAIL", said.joined(separator: "; "))
}

// MARK: 14. Print press

pass.run("Print press") {
    guard options.printPress || options.printPressIn != nil else { return ("SKIP", "neither --print-press nor --print-press-in") }
    if let name = options.printPressIn {
        guard !printTargetsRunning.contains(name) && !NSWorkspace.shared.runningApplications.contains(where: { $0.localizedName == name }) else {
            return ("SKIP", "\(name) was already running")
        }
    } else {
        guard printTargetsRunning.isEmpty else { return ("SKIP", "\(printTargetsRunning.joined(separator: ", ")) was already running when the pass began") }
    }
    guard let window = show("print/PM-0003", titled: "Bracket") else { return ("FAIL", "the bracket's Print tab did not open") }
    pause(3)
    guard let print = pass.element({ ($0.role == kAXMenuButtonRole || $0.role == kAXButtonRole || $0.role == kAXPopUpButtonRole) && $0.name == "Print" }) else {
        return ("FAIL", "no Print button")
    }
    // What the button's menu offers; with --print-press-in, the one item chosen from it.
    AXUIElementPerformAction(print.element, kAXShowMenuAction as CFString)
    pause(1)
    let items = driver.ax.all(depth: 8).filter { $0.role == kAXMenuItemRole && !$0.title.isEmpty }
    let offered = items.map(\.title)
    let before = Set(NSWorkspace.shared.runningApplications.map(\.processIdentifier))
    if let name = options.printPressIn {
        guard let item = items.first(where: { $0.title == "Open in \(name)" }) else {
            driver.key(53)
            return ("FAIL", "the menu offers \(offered), not “Open in \(name)”")
        }
        item.press()
    } else {
        driver.key(53)
        pause(0.5)
        print.press()
    }
    var started: NSRunningApplication?
    wait(20) {
        started = NSWorkspace.shared.runningApplications.first { !before.contains($0.processIdentifier) && $0.activationPolicy == .regular }
        return started != nil
    }
    guard let started else { return ("FAIL", "the menu offered \(offered); the press started no app") }
    let pid = started.processIdentifier
    pause(8)
    let args = run("/bin/ps", ["-o", "args=", "-p", "\(pid)"]).0.trimmingCharacters(in: .whitespacesAndNewlines)
    let files = run("/usr/sbin/lsof", ["-p", "\(pid)"]).0.split(separator: "\n").filter { $0.contains(".gcode.3mf") }.map { String($0.split(separator: " ").last ?? "") }
    let windows = (CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []).filter { $0[kCGWindowOwnerPID as String] as? Int32 == pid }
    if let number = windows.first?[kCGWindowNumber as String] as? Int {
        _ = run("/usr/sbin/screencapture", ["-x", "-o", "-l\(number)", options.out.appending(path: String(format: "%02d-print-target.png", pass.step)).path])
    }
    let names = windows.compactMap { $0[kCGWindowName as String] as? String }.filter { !$0.isEmpty }
    kill(pid, SIGTERM)
    _ = window
    let handed = !files.isEmpty || args.contains(".gcode.3mf") || names.contains { $0.contains("bracket") }
    return (handed ? "PASS" : "FAIL", "the menu offered \(offered); the press started \(started.localizedName ?? "?") (pid \(pid)); args “\(args.suffix(120))”; open sliced files \(files); windows \(names); quit by pid")
}

finish()
