import AppKit
import Engine
import SwiftUI

/// Whether something checked out. A state this app does not know reads as `unmeasured`.
public enum CheckState: String, Codable, Sendable, CaseIterable {
    case pass
    case fail
    case unmeasured
    /// The engine is measuring it now.
    case measuring

    public init(from decoder: Decoder) throws {
        let text = try decoder.singleValueContainer().decode(String.self)
        self = CheckState(rawValue: text) ?? .unmeasured
    }

    /// What the mark says to VoiceOver and in a tooltip.
    public var title: String {
        switch self {
        case .pass: "Passes"
        case .fail: "Fails"
        case .unmeasured: "Could not measure"
        case .measuring: "Measuring"
        }
    }

    public var systemImage: String {
        switch self {
        case .pass: "checkmark.circle.fill"
        case .fail: "xmark.circle.fill"
        case .unmeasured: "questionmark.circle"
        case .measuring: "circle.dotted"
        }
    }

    public var tint: Color {
        switch self {
        case .pass: Palette.pass
        case .fail: Palette.fail
        case .unmeasured, .measuring: Palette.unmeasured
        }
    }
}

/// A pass, fail or could-not-measure mark, or a spinner while the engine measures.
public struct StateMark: View {
    private let state: CheckState

    public init(_ state: CheckState) {
        self.state = state
    }

    public var body: some View {
        Group {
            if state == .measuring {
                // Drawn by SwiftUI rather than an AppKit spinner, so rows can read the mark with
                // their own words.
                Image(systemName: "progress.indicator")
                    .symbolEffect(.variableColor.iterative, options: .repeating)
                    .foregroundStyle(.secondary)
                    .frame(width: 16, height: 16)
            } else {
                Image(systemName: state.systemImage)
                    .foregroundStyle(state.tint)
                    .imageScale(.medium)
            }
        }
        .help(state.title)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(state.title)
    }
}

/// Floating controls over a stage: a glass capsule, never a panel with a border.
public struct GlassCapsule<Content: View>: View {
    private let content: Content

    public init(@ViewBuilder content: () -> Content) {
        self.content = content()
    }

    public var body: some View {
        content
            .padding(.horizontal, Spacing.m)
            .padding(.vertical, Spacing.s - Spacing.xxs)
            .glassEffect(.regular, in: .capsule)
    }
}

/// One fact: a label, and its value beside it. Put rows in a `Grid` so their columns line up.
public struct KeyValueRow<Value: View>: View {
    private let label: String
    private let value: Value

    public init(_ label: String, @ViewBuilder value: () -> Value) {
        self.label = label
        self.value = value()
    }

    public var body: some View {
        GridRow(alignment: .firstTextBaseline) {
            Text(label)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.trailing)
                .fixedSize()
                .gridColumnAlignment(.trailing)
            // No accessibility label is laid over the value: a label override on a value that
            // holds selectable text sends AppKit and SwiftUI asking each other for it without end.
            value
                .fixedSize(horizontal: false, vertical: true)
                .gridColumnAlignment(.leading)
        }
    }
}

extension KeyValueRow where Value == KeyValueText {
    /// A row whose value is text; digits line up and the text can be selected.
    public init(_ label: String, value: String) {
        self.init(label) { KeyValueText(value: value) }
    }
}

/// The value of a `KeyValueRow` that is plain text.
public struct KeyValueText: View {
    let value: String

    public var body: some View {
        Text(value)
            .numberRole()
            .textSelection(.enabled)
    }
}

/// A place or a pane with nothing in it, saying what is missing.
public struct EmptyState: View {
    private let title: String
    private let systemImage: String
    private let message: String?

    public init(_ title: String, systemImage: String, message: String? = nil) {
        self.title = title
        self.systemImage = systemImage
        self.message = message
    }

    public var body: some View {
        ContentUnavailableView {
            Label(title, systemImage: systemImage)
        } description: {
            if let message { Text(message) }
        }
    }
}

/// What failed, in the engine's own words, and what to do next when the engine says.
public struct FailureState: View {
    private let title: String
    private let error: EngineError
    private let retry: (() -> Void)?

    /// `title` says what was being done, such as "Couldn't list the parts".
    public init(_ title: String, error: EngineError, retry: (() -> Void)? = nil) {
        self.title = title
        self.error = error
        self.retry = retry
    }

    public var body: some View {
        ContentUnavailableView {
            Label(title, systemImage: "exclamationmark.triangle")
        } description: {
            Text(error.message)
            if let hint = error.hint { Text(hint) }
        } actions: {
            if let retry { Button("Try Again", action: retry) }
        }
        .textSelection(.enabled)
    }
}

/// Copies text, and says so for a moment.
public struct CopyButton: View {
    private let text: String
    private let title: String
    @State private var copied = false

    /// `title` names what is copied, such as "Copy Pick".
    public init(_ title: String = "Copy", text: String) {
        self.title = title
        self.text = text
    }

    public var body: some View {
        Button {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
            copied = true
            AccessibilityNotification.Announcement("Copied").post()
        } label: {
            Label(copied ? "Copied" : title, systemImage: copied ? "checkmark" : "doc.on.doc")
                .contentTransition(.symbolEffect(.replace))
        }
        .help(title)
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(1.5))
            copied = false
        }
    }
}
