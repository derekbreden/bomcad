import AppKit
import ApplicationServices

/// Reads a window's accessibility tree in-process, as VoiceOver or any accessibility client does
/// from outside: the role, label, title, value and children of every element.
@MainActor
enum AccessibilityWalk {
    /// One element: its role, the name VoiceOver reads, and its depth.
    struct Element {
        let role: String
        let name: String
        /// The tooltip, which tells an unnamed control apart.
        let help: String
        /// The value, when it is text.
        let value: String
        let depth: Int
    }

    /// Every element under `window`, depth first. With `everyAttribute`, every attribute each
    /// element names is read too, as a thorough client such as VoiceOver reads them.
    static func elements(of window: NSWindow, everyAttribute: Bool = false) -> [Element] {
        var out: [Element] = []
        visit(window, depth: 0, everyAttribute: everyAttribute, into: &out)
        return out
    }

    private static func visit(_ element: Any, depth: Int, everyAttribute: Bool, into out: inout [Element]) {
        guard depth < 48, let object = element as? NSObject else { return }
        if everyAttribute {
            for name in object.accessibilityAttributeNames() {
                _ = object.accessibilityAttributeValue(name)
            }
            if let element = object as? NSAccessibilityElementProtocol & NSAccessibilityProtocol {
                _ = (element.accessibilityLabel(), element.accessibilityTitle(), element.accessibilityValue(), element.accessibilityHelp())
            }
        }
        var role = object.accessibilityAttributeValue(.role) as? String ?? ""
        // The window's own close, minimise and zoom buttons are the system's, named by their subrole.
        if let subrole = object.accessibilityAttributeValue(.subrole) as? String, subrole.hasSuffix("Button"), role == NSAccessibility.Role.button.rawValue {
            role = subrole
        }
        // A cell answers its name only through the protocol, as VoiceOver asks for it.
        let label = object.accessibilityAttributeValue(.description) as? String ?? (object as? NSAccessibilityProtocol)?.accessibilityLabel() ?? ""
        let title = object.accessibilityAttributeValue(.title) as? String ?? ""
        let value = object.accessibilityAttributeValue(.value) as? String ?? ""
        var help = object.accessibilityAttributeValue(.help) as? String ?? ""
        if let at = object.accessibilityAttributeValue(.position) as? NSPoint { help += " at \(Int(at.x)),\(Int(at.y))" }
        let kids = (object.accessibilityAttributeValue(.children) as? [Any] ?? []).compactMap { ($0 as? NSObject)?.accessibilityAttributeValue(.description) as? String ?? ($0 as? NSObject)?.accessibilityAttributeValue(.title) as? String }
        if !kids.isEmpty { help += " holding \(kids)" }
        out.append(Element(role: role, name: label.isEmpty ? title : label, help: help, value: value, depth: depth))
        let children = object.accessibilityAttributeValue(.children) as? [Any] ?? []
        for child in children {
            visit(child, depth: depth + 1, everyAttribute: everyAttribute, into: &out)
        }
    }

    /// The controls a person can operate that VoiceOver would read with no name, each with the
    /// names of the elements it is in.
    static func unnamed(in window: NSWindow) -> [String] {
        let operable: Set<String> = [
            NSAccessibility.Role.button.rawValue, NSAccessibility.Role.checkBox.rawValue,
            NSAccessibility.Role.radioButton.rawValue, NSAccessibility.Role.popUpButton.rawValue,
            NSAccessibility.Role.menuButton.rawValue, NSAccessibility.Role.slider.rawValue,
            NSAccessibility.Role.textField.rawValue, NSAccessibility.Role.radioGroup.rawValue,
        ]
        var path: [String] = []
        var out: [String] = []
        for element in elements(of: window) {
            path = Array(path.prefix(element.depth))
            // A segmented control is read with the name of the group around it.
            let named = !element.name.isEmpty || (element.role == NSAccessibility.Role.radioGroup.rawValue && !(path.last ?? "").isEmpty)
            if operable.contains(element.role) && !named {
                out.append("\(element.role) “\(element.help)” in " + path.filter { !$0.isEmpty }.suffix(2).joined(separator: " › "))
            }
            path.append(element.name)
        }
        return out
    }

    /// Reads every element of process `pid`'s windows as a client in another process does,
    /// VoiceOver included: every attribute each names (role, description, title, value, help and
    /// children among them) and the text of each that holds text, through the accessibility API. Returns how many elements it read.
    nonisolated static func read(pid: pid_t) -> Int {
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 10)
        var count = 0
        func visit(_ element: AXUIElement, depth: Int) {
            guard depth < 48 else { return }
            count += 1
            var names: CFArray?
            AXUIElementCopyAttributeNames(element, &names)
            let attributes = Set((names as? [String] ?? []) + [kAXRoleAttribute, kAXDescriptionAttribute, kAXTitleAttribute, kAXValueAttribute, kAXHelpAttribute])
            for attribute in attributes {
                var value: CFTypeRef?
                AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
            }
            // Text is read as VoiceOver speaks it: its characters, with their attributes.
            var length: CFTypeRef?
            if AXUIElementCopyAttributeValue(element, kAXNumberOfCharactersAttribute as CFString, &length) == .success, let length = length as? Int, length > 0 {
                var range = CFRange(location: 0, length: length)
                if let whole = AXValueCreate(.cfRange, &range) {
                    var text: CFTypeRef?
                    AXUIElementCopyParameterizedAttributeValue(element, kAXAttributedStringForRangeParameterizedAttribute as CFString, whole, &text)
                }
            }
            // And pointed at, as Accessibility Inspector and VoiceOver's mouse tracking do.
            var position: CFTypeRef?
            var size: CFTypeRef?
            var at = CGPoint.zero
            var extent = CGSize.zero
            if AXUIElementCopyAttributeValue(element, kAXPositionAttribute as CFString, &position) == .success,
                AXUIElementCopyAttributeValue(element, kAXSizeAttribute as CFString, &size) == .success,
                let position, let size, AXValueGetValue(position as! AXValue, .cgPoint, &at), AXValueGetValue(size as! AXValue, .cgSize, &extent)
            {
                var hit: AXUIElement?
                AXUIElementCopyElementAtPosition(app, Float(at.x + extent.width / 2), Float(at.y + extent.height / 2), &hit)
                if let hit {
                    for attribute in [kAXRoleAttribute, kAXDescriptionAttribute, kAXTitleAttribute, kAXValueAttribute] {
                        var value: CFTypeRef?
                        AXUIElementCopyAttributeValue(hit, attribute as CFString, &value)
                    }
                }
            }
            var children: CFTypeRef?
            AXUIElementCopyAttributeValue(element, kAXChildrenAttribute as CFString, &children)
            for child in children as? [AXUIElement] ?? [] {
                visit(child, depth: depth + 1)
            }
        }
        visit(app, depth: 0)
        return count
    }

    /// Reads this process's windows from a process of its own (this executable, run with
    /// `--read-accessibility <pid>`), as VoiceOver would; how many elements it read, or `nil`
    /// when the reader failed.
    static func readFromAnotherProcess() async -> Int? {
        let reader = Process()
        reader.executableURL = URL(fileURLWithPath: CommandLine.arguments[0])
        reader.arguments = ["--read-accessibility", String(getpid())]
        let pipe = Pipe()
        reader.standardOutput = pipe
        let ended: Void? = await withCheckedContinuation { done in
            reader.terminationHandler = { _ in done.resume(returning: ()) }
            do { try reader.run() } catch { done.resume(returning: nil) }
        }
        guard ended != nil, reader.terminationStatus == 0 else { return nil }
        let text = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
        return Int(text.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    /// Walks `window` every `interval` until the returned timer is invalidated: an accessibility
    /// client reading while the stage's overlays come and go.
    static func keepWalking(_ window: NSWindow, every interval: TimeInterval, walks: @escaping @MainActor (Int) -> Void) -> Timer {
        var count = 0
        return Timer.scheduledTimer(withTimeInterval: interval, repeats: true) { _ in
            MainActor.assumeIsolated {
                count += elements(of: window).count
                walks(count)
            }
        }
    }
}
