import AppKit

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
        let depth: Int
    }

    /// Every element under `window`, depth first.
    static func elements(of window: NSWindow) -> [Element] {
        var out: [Element] = []
        visit(window, depth: 0, into: &out)
        return out
    }

    private static func visit(_ element: Any, depth: Int, into out: inout [Element]) {
        guard depth < 48, let object = element as? NSObject else { return }
        var role = object.accessibilityAttributeValue(.role) as? String ?? ""
        // The window's own close, minimise and zoom buttons are the system's, named by their subrole.
        if let subrole = object.accessibilityAttributeValue(.subrole) as? String, subrole.hasSuffix("Button"), role == NSAccessibility.Role.button.rawValue {
            role = subrole
        }
        // A cell answers its name only through the protocol, as VoiceOver asks for it.
        let label = object.accessibilityAttributeValue(.description) as? String ?? (object as? NSAccessibilityProtocol)?.accessibilityLabel() ?? ""
        let title = object.accessibilityAttributeValue(.title) as? String ?? ""
        _ = object.accessibilityAttributeValue(.value)
        var help = object.accessibilityAttributeValue(.help) as? String ?? ""
        if let at = object.accessibilityAttributeValue(.position) as? NSPoint { help += " at \(Int(at.x)),\(Int(at.y))" }
        let kids = (object.accessibilityAttributeValue(.children) as? [Any] ?? []).compactMap { ($0 as? NSObject)?.accessibilityAttributeValue(.description) as? String ?? ($0 as? NSObject)?.accessibilityAttributeValue(.title) as? String }
        if !kids.isEmpty { help += " holding \(kids)" }
        out.append(Element(role: role, name: label.isEmpty ? title : label, help: help, depth: depth))
        let children = object.accessibilityAttributeValue(.children) as? [Any] ?? []
        for child in children {
            visit(child, depth: depth + 1, into: &out)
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
