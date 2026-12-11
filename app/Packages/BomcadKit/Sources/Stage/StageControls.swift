import AppKit
import SwiftUI

/// A switch on the stage drawn as its symbol: in the label colour while off, and on the accent
/// colour while on, as the selected segment of a segmented control is, so neither state reads as
/// disabled over any model.
public struct StageToolStyle: ToggleStyle {
    public init() {}

    public func makeBody(configuration: Configuration) -> some View {
        Button {
            configuration.isOn.toggle()
        } label: {
            configuration.label
                .labelStyle(.iconOnly)
                .font(.body.weight(.medium))
                .foregroundStyle(configuration.isOn ? AnyShapeStyle(.white) : AnyShapeStyle(.primary))
                .frame(width: 30, height: 24)
                .background {
                    if configuration.isOn { Capsule().fill(.tint) }
                }
                .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .accessibilityValue(configuration.isOn ? "On" : "Off")
        .accessibilityAddTraits(configuration.isOn ? .isSelected : [])
    }
}

/// A segmented control over the stage, named for VoiceOver on the control itself: one choice of
/// a few, each a short word.
public struct StageSegments<Value: Hashable>: NSViewRepresentable {
    private let title: String
    private let help: String
    private let choices: [(value: Value, label: String)]
    @Binding private var selection: Value

    /// `title` is what VoiceOver calls the control; `help` its tooltip.
    public init(_ title: String, help: String, selection: Binding<Value>, choices: [(value: Value, label: String)]) {
        self.title = title
        self.help = help
        self.choices = choices
        _selection = selection
    }

    public func makeCoordinator() -> Coordinator { Coordinator() }

    public func makeNSView(context: Context) -> NSSegmentedControl {
        let control = NSSegmentedControl(labels: choices.map(\.label), trackingMode: .selectOne, target: context.coordinator, action: #selector(Coordinator.chose(_:)))
        control.setContentHuggingPriority(.required, for: .horizontal)
        update(control, context: context)
        return control
    }

    public func updateNSView(_ control: NSSegmentedControl, context: Context) {
        update(control, context: context)
    }

    private func update(_ control: NSSegmentedControl, context: Context) {
        context.coordinator.choose = { index in
            if choices.indices.contains(index) { selection = choices[index].value }
        }
        if control.segmentCount != choices.count || (0..<choices.count).contains(where: { control.label(forSegment: $0) != choices[$0].label }) {
            control.segmentCount = choices.count
            for (index, choice) in choices.enumerated() { control.setLabel(choice.label, forSegment: index) }
        }
        control.selectedSegment = choices.firstIndex { $0.value == selection } ?? -1
        control.isEnabled = context.environment.isEnabled
        control.toolTip = help
        // VoiceOver reads the control through its cell.
        // VoiceOver reads a segmented control through its cell.
        control.cell?.setAccessibilityLabel(title)
    }

    public func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSSegmentedControl, context: Context) -> CGSize? {
        nsView.intrinsicContentSize
    }

    /// Hands a click on a segment to the binding.
    public final class Coordinator: NSObject {
        var choose: (Int) -> Void = { _ in }

        @objc func chose(_ control: NSSegmentedControl) {
            choose(control.selectedSegment)
        }
    }
}
