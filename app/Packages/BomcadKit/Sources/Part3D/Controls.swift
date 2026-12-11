import Design
import Engine
import Stage
import SwiftUI

/// Bottom centre: what a click picks, then Section, X-ray, Edges and Rulers.
struct ControlsCapsule: View {
    @Bindable var model: StageModel
    let options: ViewOptions

    var body: some View {
        ViewThatFits(in: .horizontal) {
            bar.labelStyle(.titleAndIcon).fixedSize()
            bar.labelStyle(.titleOnly).fixedSize()
            VStack(spacing: Spacing.s) {
                selectionMode
                tools.labelStyle(.titleOnly)
            }
            .fixedSize()
            .padding(.horizontal, Spacing.m)
            .padding(.vertical, Spacing.s)
            .glassEffect(.regular, in: .rect(cornerRadius: 18))
        }
    }

    private var selectionMode: some View {
        StageSegments(
            "Select", help: "What a click selects", selection: $model.mode,
            choices: [(.part, "Part"), (.face, "Face"), (.edge, "Edge")])
    }

    private var bar: some View {
        GlassCapsule {
            HStack(spacing: Spacing.s) {
                selectionMode
                Divider().frame(height: 18)
                tools
            }
        }
    }

    private var tools: some View {
        HStack(spacing: 2) {
            tool("Section", systemImage: "square.split.1x2", key: "s", isOn: { options.section != nil }) { options.setSection($0) }
            tool("X-ray", systemImage: "cube.transparent", key: "x", isOn: { options.xray }) { options.setXray($0) }
            tool("Edges", systemImage: "square.dashed", key: "e", isOn: { options.edges }) { options.setEdges($0) }
            tool("Rulers", systemImage: "ruler", key: "r", isOn: { options.rulers }) { options.setRulers($0) }
            if options.anythingHidden {
                Divider().frame(height: 18)
                Button("Show All") { options.showAll() }
                    .help("Show every solid again")
            }
        }
    }

    /// A switch drawn as a symbol button, with a tooltip, a VoiceOver label and ⌥⌘-`key`.
    private func tool(
        _ title: String, systemImage: String, key: KeyEquivalent,
        isOn: @escaping @MainActor @Sendable () -> Bool, set: @escaping @MainActor @Sendable (Bool) -> Void
    ) -> some View {
        Toggle(isOn: Binding(get: isOn, set: set)) {
            Label(title, systemImage: systemImage)
        }
        .toggleStyle(StageToolStyle())
        .keyboardShortcut(key, modifiers: [.command, .option])
        .help("\(title) (⌥⌘\(String(key.character).uppercased()))")
    }
}

/// Above the controls while something is selected: its name, Copy Pick, Isolate, Hide, Frame.
struct SelectionCapsule: View {
    let selection: StagePick
    let model: StageModel
    let options: ViewOptions

    var body: some View {
        ViewThatFits(in: .horizontal) {
            actions.labelStyle(.titleAndIcon).fixedSize()
            actions.labelStyle(.iconOnly)
        }
        .transition(.move(edge: .bottom).combined(with: .opacity))
    }

    private var actions: some View {
        GlassCapsule {
            HStack(spacing: Spacing.m) {
                Text(selection.label)
                    .font(.callout.weight(.medium))
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: 220)
                    .help(selection.label)
                Divider().frame(height: 18)
                CopyButton("Copy Pick", text: selection.pick)
                    .help("Copy Pick (⌥⌘C)")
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
            .tint(Palette.marine)
        }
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
                StageSegments(
                    "Section axis", help: "The axis the section cuts across",
                    selection: Binding(get: { options.section?.axis }, set: { if let axis = $0 { options.setSectionAxis(axis) } }),
                    choices: SectionAxis.allCases.map { (Optional($0), $0.title) })
                Button("Flip", systemImage: "arrow.left.arrow.right") { options.flipSection() }
                    .buttonStyle(.borderless)
                    .help("Keep the other side")
            }
        }
        .fixedSize()
        .transition(.move(edge: .bottom).combined(with: .opacity))
    }
}
