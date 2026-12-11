import Design
import Engine
import Stage
import SwiftUI

/// Bottom centre: what a click picks, then Section, X-ray, Edges and Rulers.
struct ControlsCapsule: View {
    @Bindable var model: StageModel
    let options: ViewOptions

    var body: some View {
        GlassCapsule {
            HStack(spacing: Spacing.m) {
                Picker("Select", selection: $model.mode) {
                    Text("Part").tag(PickMode.part)
                    Text("Face").tag(PickMode.face)
                    Text("Edge").tag(PickMode.edge)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .fixedSize()
                .help("What a click selects")
                .accessibilityLabel("Select")

                Divider().frame(height: 18)

                HStack(spacing: Spacing.xs) {
                    tool("Section", systemImage: "square.split.1x2", key: "s", isOn: { options.section != nil }) {
                        options.setSection($0)
                    }
                    tool("X-ray", systemImage: "cube.transparent", key: "x", isOn: { options.xray }) { options.setXray($0) }
                    tool("Edges", systemImage: "square.dashed", key: "e", isOn: { options.edges }) { options.setEdges($0) }
                    tool("Rulers", systemImage: "ruler", key: "r", isOn: { options.rulers }) { options.setRulers($0) }
                }

                if options.anythingHidden {
                    Divider().frame(height: 18)
                    Button("Show All") { options.showAll() }
                        .help("Show every solid again")
                }
            }
            .controlSize(.regular)
        }
        .fixedSize()
    }

    /// A switch drawn as a symbol button, with a tooltip, a VoiceOver label and ⌥⌘-`key`.
    private func tool(
        _ title: String, systemImage: String, key: KeyEquivalent,
        isOn: @escaping @MainActor @Sendable () -> Bool, set: @escaping @MainActor @Sendable (Bool) -> Void
    ) -> some View {
        Toggle(isOn: Binding(get: isOn, set: set)) {
            Label(title, systemImage: systemImage)
        }
        .toggleStyle(.button)
        .labelStyle(.iconOnly)
        .buttonStyle(.borderless)
        .keyboardShortcut(key, modifiers: [.command, .option])
        .help("\(title) (⌥⌘\(String(key.character).uppercased()))")
        .accessibilityLabel(title)
    }
}

/// Above the controls while something is selected: its name, Copy Pick, Isolate, Hide, Frame.
struct SelectionCapsule: View {
    let selection: StagePick
    let model: StageModel
    let options: ViewOptions

    var body: some View {
        GlassCapsule {
            HStack(spacing: Spacing.m) {
                Text(selection.label)
                    .font(.callout.weight(.medium))
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: 260)
                    .textSelection(.enabled)
                Divider().frame(height: 18)
                CopyButton("Copy Pick", text: selection.pick)
                    .help("Copy Pick (⌘C)")
                Button("Isolate", systemImage: "circle.dashed.inset.filled") { options.isolate(selection.solid) }
                    .help("Show \(selection.solid) by itself")
                Button("Hide", systemImage: "eye.slash") {
                    options.hide(selection.solid)
                    Task { await model.clearSelection() }
                }
                .help("Hide \(selection.solid)")
                Button("Frame", systemImage: "viewfinder") {
                    Task { _ = try? await model.command(["do": "frame", "solids": selection.solid]) }
                }
                .help("Fit \(selection.solid) in the view")
            }
            .buttonStyle(.borderless)
            .labelStyle(.titleAndIcon)
        }
        .fixedSize()
        .transition(.move(edge: .bottom).combined(with: .opacity))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Selected \(selection.label)")
    }
}

/// Beside an active section: the axis it cuts across, and Flip.
struct SectionCapsule: View {
    let options: ViewOptions

    var body: some View {
        GlassCapsule {
            HStack(spacing: Spacing.m) {
                Text("Section")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                Picker("Axis", selection: Binding(get: { options.section?.axis }, set: { if let axis = $0 { options.setSectionAxis(axis) } })) {
                    ForEach(SectionAxis.allCases) { axis in
                        Text(axis.title).tag(Optional(axis))
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .fixedSize()
                .help("The axis the section cuts across")
                .accessibilityLabel("Section axis")
                Button("Flip", systemImage: "arrow.left.arrow.right") { options.flipSection() }
                    .buttonStyle(.borderless)
                    .help("Keep the other side")
            }
        }
        .fixedSize()
        .transition(.move(edge: .bottom).combined(with: .opacity))
    }
}
