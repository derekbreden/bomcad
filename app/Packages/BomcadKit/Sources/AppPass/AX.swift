import AppKit
import ApplicationServices

/// One element of another process's accessibility tree, read and operated as VoiceOver does.
struct AX: CustomStringConvertible {
    let element: AXUIElement

    static func app(_ pid: pid_t) -> AX {
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 10)
        return AX(element: app)
    }

    func value(_ attribute: String) -> CFTypeRef? {
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(element, attribute as CFString, &value) == .success else { return nil }
        return value
    }

    func string(_ attribute: String) -> String? { value(attribute) as? String }

    var role: String { string(kAXRoleAttribute) ?? "" }
    var subrole: String { string(kAXSubroleAttribute) ?? "" }
    var title: String { string(kAXTitleAttribute) ?? "" }
    var label: String { string(kAXDescriptionAttribute) ?? "" }
    var text: String { (value(kAXValueAttribute) as? String) ?? "" }
    var help: String { string(kAXHelpAttribute) ?? "" }
    /// The name VoiceOver reads: the description, else the title.
    var name: String { label.isEmpty ? title : label }
    var number: Double? { (value(kAXValueAttribute) as? NSNumber)?.doubleValue }
    var enabled: Bool { (value(kAXEnabledAttribute) as? Bool) ?? true }

    var children: [AX] {
        (value(kAXChildrenAttribute) as? [AXUIElement] ?? []).map(AX.init)
    }

    var windows: [AX] {
        (value(kAXWindowsAttribute) as? [AXUIElement] ?? []).map(AX.init)
    }

    /// The frame in screen points, top-left origin.
    var frame: CGRect? {
        guard let p = value(kAXPositionAttribute), let s = value(kAXSizeAttribute) else { return nil }
        var point = CGPoint.zero
        var size = CGSize.zero
        guard AXValueGetValue(p as! AXValue, .cgPoint, &point), AXValueGetValue(s as! AXValue, .cgSize, &size) else { return nil }
        return CGRect(origin: point, size: size)
    }

    var description: String { "\(role) “\(name)”\(text.isEmpty ? "" : " = \(text.prefix(40))")" }

    @discardableResult
    func press() -> Bool {
        AXUIElementPerformAction(element, kAXPressAction as CFString) == .success
    }

    @discardableResult
    func set(_ attribute: String, _ value: CFTypeRef) -> Bool {
        AXUIElementSetAttributeValue(element, attribute as CFString, value) == .success
    }

    func setSize(_ size: CGSize) {
        var s = size
        if let v = AXValueCreate(.cgSize, &s) { set(kAXSizeAttribute, v) }
    }

    func setPosition(_ point: CGPoint) {
        var p = point
        if let v = AXValueCreate(.cgPoint, &p) { set(kAXPositionAttribute, v) }
    }

    /// Every element below, depth first, `limit` at most.
    func all(depth: Int = 40, limit: Int = 20000) -> [AX] {
        var out: [AX] = []
        func visit(_ e: AX, _ d: Int) {
            guard d < depth, out.count < limit else { return }
            out.append(e)
            for c in e.children { visit(c, d + 1) }
        }
        visit(self, 0)
        return out
    }

    func first(where test: (AX) -> Bool) -> AX? {
        all().first(where: test)
    }

    /// Reads everything a thorough client reads: every attribute each element names, the text of
    /// each that holds text, and what lies under its middle. Returns how many elements it read.
    static func readWhole(_ pid: pid_t) -> Int {
        let app = AX.app(pid).element
        var count = 0
        func visit(_ element: AXUIElement, _ depth: Int) {
            guard depth < 48 else { return }
            count += 1
            var names: CFArray?
            AXUIElementCopyAttributeNames(element, &names)
            for attribute in names as? [String] ?? [] {
                var value: CFTypeRef?
                AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
            }
            var length: CFTypeRef?
            if AXUIElementCopyAttributeValue(element, kAXNumberOfCharactersAttribute as CFString, &length) == .success,
                let length = length as? Int, length > 0
            {
                var range = CFRange(location: 0, length: length)
                if let whole = AXValueCreate(.cfRange, &range) {
                    var text: CFTypeRef?
                    AXUIElementCopyParameterizedAttributeValue(element, kAXAttributedStringForRangeParameterizedAttribute as CFString, whole, &text)
                }
            }
            if let frame = AX(element: element).frame, frame.width > 0 {
                var hit: AXUIElement?
                AXUIElementCopyElementAtPosition(app, Float(frame.midX), Float(frame.midY), &hit)
            }
            var children: CFTypeRef?
            AXUIElementCopyAttributeValue(element, kAXChildrenAttribute as CFString, &children)
            for child in children as? [AXUIElement] ?? [] { visit(child, depth + 1) }
        }
        visit(app, 0)
        return count
    }
}

/// The app's menu bar: a menu item by its path of titles.
func menuItem(_ pid: pid_t, _ path: [String]) -> AX? {
    guard let bar = AX.app(pid).value(kAXMenuBarAttribute) else { return nil }
    var current = AX(element: bar as! AXUIElement)
    for title in path {
        // A menu bar item holds its menu, which holds the items.
        let candidates = current.children.flatMap { $0.role == kAXMenuRole ? $0.children : [$0] }
        guard let next = candidates.first(where: { $0.title == title }) else { return nil }
        current = next
    }
    return current
}

@discardableResult
func pressMenu(_ pid: pid_t, _ path: [String]) -> Bool {
    // Menus answer for the key window, so the app comes forward first; another app that takes
    // the front meanwhile is waited out a few times.
    for _ in 0..<6 {
        AX.app(pid).set(kAXFrontmostAttribute, kCFBooleanTrue)
        RunLoop.current.run(until: Date().addingTimeInterval(0.4))
        if let item = menuItem(pid, path), item.enabled { return item.press() }
    }
    return false
}
