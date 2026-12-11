import AppKit
import SwiftUI

/// What a click in a list asks for: show the thing here, or open it in a new tab.
public enum ClickIntent: Sendable {
    case show
    case openTab

    /// The intent of the event being handled now: ⌘-click and double-click open a new tab.
    @MainActor public static var current: ClickIntent {
        guard let event = NSApp.currentEvent else { return .show }
        if event.modifierFlags.contains(.command) { return .openTab }
        switch event.type {
        case .leftMouseDown, .leftMouseUp: return event.clickCount >= 2 ? .openTab : .show
        case .otherMouseDown, .otherMouseUp: return .openTab
        default: return .show
        }
    }
}

extension View {
    /// Runs `action` when the middle mouse button clicks this view. Other clicks pass through.
    public func onMiddleClick(perform action: @escaping @MainActor () -> Void) -> some View {
        overlay(MiddleClickCatcher(action: action).accessibilityHidden(true))
    }
}

private struct MiddleClickCatcher: NSViewRepresentable {
    let action: @MainActor () -> Void

    func makeNSView(context: Context) -> MiddleClickView {
        let view = MiddleClickView()
        view.action = action
        return view
    }

    func updateNSView(_ view: MiddleClickView, context: Context) {
        view.action = action
    }
}

private final class MiddleClickView: NSView {
    var action: (@MainActor () -> Void)?

    override func hitTest(_ point: NSPoint) -> NSView? {
        switch NSApp.currentEvent?.type {
        case .otherMouseDown, .otherMouseUp: super.hitTest(point)
        default: nil
        }
    }

    override func otherMouseUp(with event: NSEvent) {
        if event.buttonNumber == 2, bounds.contains(convert(event.locationInWindow, from: nil)) {
            action?()
        } else {
            super.otherMouseUp(with: event)
        }
    }

    override func otherMouseDown(with event: NSEvent) {
        if event.buttonNumber != 2 { super.otherMouseDown(with: event) }
    }
}

/// The system search field: a magnifying glass, a prompt, and a button that clears it.
public struct SearchField: NSViewRepresentable {
    @Binding private var text: String
    private let prompt: String
    private let onMoveDown: (() -> Void)?
    private let onMoveUp: (() -> Void)?
    private let onSubmit: (() -> Void)?

    public init(text: Binding<String>, prompt: String = "Search", onMoveDown: (() -> Void)? = nil,
                onMoveUp: (() -> Void)? = nil, onSubmit: (() -> Void)? = nil) {
        _text = text
        self.prompt = prompt
        self.onMoveDown = onMoveDown
        self.onMoveUp = onMoveUp
        self.onSubmit = onSubmit
    }

    public func makeNSView(context: Context) -> NSSearchField {
        let field = NSSearchField()
        field.placeholderString = prompt
        field.delegate = context.coordinator
        field.sendsSearchStringImmediately = true
        field.setAccessibilityLabel(prompt)
        field.cell?.setAccessibilityLabel(prompt)
        return field
    }

    public func updateNSView(_ field: NSSearchField, context: Context) {
        context.coordinator.parent = self
        if field.stringValue != text { field.stringValue = text }
        field.placeholderString = prompt
        field.setAccessibilityLabel(prompt)
        field.cell?.setAccessibilityLabel(prompt)
    }

    public func makeCoordinator() -> Coordinator { Coordinator(parent: self) }

    public final class Coordinator: NSObject, NSSearchFieldDelegate {
        var parent: SearchField

        init(parent: SearchField) {
            self.parent = parent
        }

        public func controlTextDidChange(_ notification: Notification) {
            guard let field = notification.object as? NSSearchField else { return }
            parent.text = field.stringValue
        }

        public func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
            let action: (() -> Void)?
            switch selector {
            case #selector(NSResponder.moveDown(_:)): action = parent.onMoveDown
            case #selector(NSResponder.moveUp(_:)): action = parent.onMoveUp
            case #selector(NSResponder.insertNewline(_:)): action = parent.onSubmit
            default: return false
            }
            guard let action else { return false }
            action()
            return true
        }
    }
}
