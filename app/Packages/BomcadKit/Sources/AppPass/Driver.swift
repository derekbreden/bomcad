import AppKit
import ApplicationServices
import CoreGraphics

/// Waits up to `seconds` for `test`, looking every quarter second.
@discardableResult
func wait(_ seconds: Double, _ test: () -> Bool) -> Bool {
    let end = Date().addingTimeInterval(seconds)
    while Date() < end {
        if test() { return true }
        pause(0.25)
    }
    return test()
}

func pause(_ seconds: Double) {
    RunLoop.current.run(until: Date().addingTimeInterval(seconds))
}

/// Runs a command and returns its standard output and exit status.
func run(_ path: String, _ arguments: [String], input: String? = nil) -> (String, Int32) {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: path)
    process.arguments = arguments
    let out = Pipe()
    process.standardOutput = out
    process.standardError = FileHandle.nullDevice
    let inPipe = Pipe()
    if input != nil { process.standardInput = inPipe }
    do { try process.run() } catch { return ("", -1) }
    if let input {
        inPipe.fileHandleForWriting.write(Data(input.utf8))
        try? inPipe.fileHandleForWriting.close()
    }
    let data = out.fileHandleForReading.readDataToEndOfFile()
    process.waitUntilExit()
    return (String(decoding: data, as: UTF8.self), process.terminationStatus)
}

/// The pid of the app under test, for a signal handler to quit it.
nonisolated(unsafe) var appUnderTest: pid_t = 0

/// The app under test: its process, windows, captures and the events posted to it.
final class Driver {
    let pid: pid_t
    let process: Process
    let out: URL

    init(app: URL, arguments: [String], out: URL) throws {
        process = Process()
        process.executableURL = app.appending(path: "Contents/MacOS/Bomcad")
        process.arguments = arguments
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        pid = process.processIdentifier
        self.out = out
    }

    /// Mouse and key events withheld because another app held the front, for the step to say so.
    var withheld = 0

    /// Whether this app is in front, after asking it to come forward.
    func ownsFront() -> Bool {
        if NSWorkspace.shared.frontmostApplication?.processIdentifier == pid { return true }
        activate()
        if NSWorkspace.shared.frontmostApplication?.processIdentifier == pid { return true }
        withheld += 1
        return false
    }

    /// The number a mouse down and its mouse up share.
    nonisolated(unsafe) static var eventNumber = 1000

    var running: Bool { process.isRunning }
    var ax: AX { AX.app(pid) }

    func quit() {
        guard process.isRunning else { return }
        process.terminate()
        if !wait(10, { !process.isRunning }) { kill(pid, SIGKILL) }
    }

    /// The app's windows on screen, front to back: window number, title and frame (top-left origin).
    func windowList() -> [(number: Int, title: String, frame: CGRect)] {
        guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] else { return [] }
        return list.compactMap { info in
            guard info[kCGWindowOwnerPID as String] as? Int32 == pid, info[kCGWindowLayer as String] as? Int == 0,
                let number = info[kCGWindowNumber as String] as? Int,
                let bounds = info[kCGWindowBounds as String] as? [String: CGFloat]
            else { return nil }
            let frame = CGRect(x: bounds["X"] ?? 0, y: bounds["Y"] ?? 0, width: bounds["Width"] ?? 0, height: bounds["Height"] ?? 0)
            guard frame.height > 60 else { return nil }
            return (number, info[kCGWindowName as String] as? String ?? "", frame)
        }
    }

    /// The window number of an AX window, matched by its frame.
    func number(of window: AX) -> Int? {
        guard let frame = window.frame else { return nil }
        return windowList().first { abs($0.frame.minX - frame.minX) < 2 && abs($0.frame.minY - frame.minY) < 2 && abs($0.frame.width - frame.width) < 2 }?.number
    }

    /// The front window that is not a panel, through accessibility.
    var frontWindow: AX? {
        if let main = ax.value(kAXMainWindowAttribute) { return AX(element: main as! AXUIElement) }
        return ax.windows.first
    }

    /// Captures `window` as the window server shows it, into the output folder.
    @discardableResult
    func capture(_ window: AX?, _ name: String) -> CGImage? {
        guard let window, let number = number(of: window) else { return nil }
        let path = out.appending(path: name + ".png").path
        _ = run("/usr/sbin/screencapture", ["-x", "-o", "-l\(number)", path])
        guard let image = NSImage(contentsOfFile: path) else { return nil }
        return image.cgImage(forProposedRect: nil, context: nil, hints: nil)
    }

    // MARK: Events posted to the app

    func post(_ type: CGEventType, at point: CGPoint, button: CGMouseButton = .left, clicks: Int = 1) {
        // An event through the session goes to whatever is in front: only to this app, never to
        // another the person (or anything else) has brought forward meanwhile.
        guard ownsFront() else { return }
        let source = CGEventSource(stateID: .privateState)
        guard let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: button) else { return }
        event.setIntegerValueField(.mouseEventClickState, value: Int64(clicks))
        event.setIntegerValueField(.mouseEventNumber, value: Int64(Driver.eventNumber))
        if type == .leftMouseUp || type == .rightMouseUp { Driver.eventNumber += 1 }
        // An event posted to a process names the window it is for, as the window server's own do.
        if let window = windowList().first(where: { $0.frame.contains(point) }) {
            event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(window.number))
            event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(window.number))
        }
        // AppKit lets a mouse event posted to the process alone fall, so it goes through the
        // login session to the app's own window, frontmost; each gesture puts the pointer back.
        event.post(tap: .cgSessionEventTap)
    }

    func click(_ point: CGPoint, clicks: Int = 1) {
        activate()
        let back = CGEvent(source: nil)?.location ?? point
        defer { CGWarpMouseCursorPosition(back) }
        post(.mouseMoved, at: point)
        pause(0.1)
        for n in 1...clicks {
            post(.leftMouseDown, at: point, clicks: n)
            pause(0.05)
            post(.leftMouseUp, at: point, clicks: n)
        }
    }

    /// Holds the mouse down at `point` for `seconds`, running `during` while it is down.
    func hold(_ point: CGPoint, for seconds: Double, during: () -> Void) {
        let back = CGEvent(source: nil)?.location ?? point
        defer { CGWarpMouseCursorPosition(back) }
        post(.mouseMoved, at: point)
        pause(0.1)
        post(.leftMouseDown, at: point)
        pause(seconds)
        during()
        post(.leftMouseUp, at: point)
    }

    /// Presses a key with modifiers, through the login session to the app in front.
    func key(_ code: CGKeyCode, _ flags: CGEventFlags = []) {
        guard ownsFront() else { return }
        for down in [true, false] {
            guard let event = CGEvent(keyboardEventSource: CGEventSource(stateID: .privateState), virtualKey: code, keyDown: down) else { continue }
            event.flags = flags
            event.post(tap: .cgSessionEventTap)
            pause(0.05)
        }
    }

    func drag(from a: CGPoint, by d: CGSize) {
        let back = CGEvent(source: nil)?.location ?? a
        defer { CGWarpMouseCursorPosition(back) }
        post(.mouseMoved, at: a)
        post(.leftMouseDown, at: a)
        for i in 1...12 {
            pause(0.016)
            post(.leftMouseDragged, at: CGPoint(x: a.x + d.width * Double(i) / 12, y: a.y + d.height * Double(i) / 12))
        }
        post(.leftMouseUp, at: CGPoint(x: a.x + d.width, y: a.y + d.height))
    }

    /// Brings the app forward with its front window key, so a click lands rather than only
    /// bringing the window forward.
    func activate() {
        for _ in 0..<6 {
            ax.set(kAXFrontmostAttribute, kCFBooleanTrue)
            if let window = frontWindow {
                window.set(kAXMainAttribute, kCFBooleanTrue)
                AXUIElementPerformAction(window.element, kAXRaiseAction as CFString)
            }
            pause(0.5)
            if NSWorkspace.shared.frontmostApplication?.processIdentifier == pid { return }
        }
    }

    /// Hands the app a link as the system does when the person clicks one: a GetURL Apple event,
    /// addressed to this process alone.
    func open(link: String) {
        let target = NSAppleEventDescriptor(processIdentifier: pid)
        let event = NSAppleEventDescriptor.appleEvent(
            withEventClass: AEEventClass(kInternetEventClass), eventID: AEEventID(kAEGetURL), targetDescriptor: target,
            returnID: AEReturnID(kAutoGenerateReturnID), transactionID: AETransactionID(kAnyTransactionID))
        event.setParam(NSAppleEventDescriptor(string: link), forKeyword: keyDirectObject)
        _ = try? event.sendEvent(options: [.noReply], timeout: 10)
    }

    /// The process's memory footprint, as `footprint` reports it.
    func footprint() -> String {
        let (text, _) = run("/usr/bin/footprint", ["\(pid)"])
        if let line = text.split(separator: "\n").first(where: { $0.contains("Footprint:") }) {
            return line.trimmingCharacters(in: .whitespaces)
        }
        let (rss, _) = run("/bin/ps", ["-o", "rss=", "-p", "\(pid)"])
        return "rss \(Int(rss.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0 / 1024) MB"
    }
}

// MARK: Pictures

/// The pixels of a capture, in the capture's pixel grid.
struct Pixels {
    let width: Int
    let height: Int
    let data: [UInt8]

    init?(_ image: CGImage?) {
        guard let image else { return nil }
        width = image.width
        height = image.height
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        guard let context = CGContext(
            data: &bytes, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        else { return nil }
        context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        data = bytes
    }

    func rgb(_ x: Int, _ y: Int) -> (Int, Int, Int) {
        let i = (y * width + x) * 4
        return (Int(data[i]), Int(data[i + 1]), Int(data[i + 2]))
    }

    /// Whether a pixel is the studio's slate (grey-blue, mid-dark, low saturation), or the bed;
    /// a near-black solid is darker than either.
    static func slate(_ c: (Int, Int, Int)) -> Bool {
        let (r, g, b) = c
        let hi = max(r, g, b), lo = min(r, g, b)
        return hi >= 56 && hi < 140 && hi - lo < 40 && b >= r
    }

    /// The share of pixels in `rect` that differ from the rect's most common colour by more than
    /// `step` in all three channels together: near 0 for a flat placeholder, more for a picture.
    func varied(in rect: CGRect, step: Int = 60) -> Double {
        let x0 = max(0, Int(rect.minX)), x1 = min(width, Int(rect.maxX))
        let y0 = max(0, Int(rect.minY)), y1 = min(height, Int(rect.maxY))
        guard x0 < x1, y0 < y1 else { return 0 }
        var counts: [Int: Int] = [:]
        var samples: [(Int, Int, Int)] = []
        for y in stride(from: y0, to: y1, by: 2) {
            for x in stride(from: x0, to: x1, by: 2) {
                let c = rgb(x, y)
                samples.append(c)
                counts[(c.0 / 16) << 8 | (c.1 / 16) << 4 | (c.2 / 16), default: 0] += 1
            }
        }
        guard let common = counts.max(by: { $0.value < $1.value })?.key else { return 0 }
        let base = ((common >> 8 & 15) * 16 + 8, (common >> 4 & 15) * 16 + 8, (common & 15) * 16 + 8)
        let off = samples.filter { abs($0.0 - base.0) + abs($0.1 - base.1) + abs($0.2 - base.2) > step }.count
        return Double(off) / Double(max(samples.count, 1))
    }

    /// The box of pixels in `rect` (capture pixels) that are not the studio, and how many there are.
    func drawn(in rect: CGRect, except holes: [CGRect] = []) -> (count: Int, box: CGRect) {
        var count = 0
        var lo = CGPoint(x: CGFloat.infinity, y: CGFloat.infinity)
        var hi = CGPoint(x: -CGFloat.infinity, y: -CGFloat.infinity)
        let x0 = max(0, Int(rect.minX)), x1 = min(width, Int(rect.maxX))
        let y0 = max(0, Int(rect.minY)), y1 = min(height, Int(rect.maxY))
        guard x0 < x1, y0 < y1 else { return (0, .null) }
        for y in stride(from: y0, to: y1, by: 2) {
            for x in stride(from: x0, to: x1, by: 2) where !Pixels.slate(rgb(x, y)) && !holes.contains(where: { $0.contains(CGPoint(x: x, y: y)) }) {
                count += 1
                lo.x = min(lo.x, CGFloat(x)); lo.y = min(lo.y, CGFloat(y))
                hi.x = max(hi.x, CGFloat(x)); hi.y = max(hi.y, CGFloat(y))
            }
        }
        return count == 0 ? (0, .null) : (count, CGRect(x: lo.x, y: lo.y, width: hi.x - lo.x, height: hi.y - lo.y))
    }
}
