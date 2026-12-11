import Design
import Engine
import Stage
import SwiftUI

/// A part or assembly on the stage, with the tools for looking at it.
public struct Part3DView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        TabStage(tab: tab) { model in
            Part3DOverlay(tab: tab, model: model)
        }
    }
}

/// Everything floating over a 3D stage.
struct Part3DOverlay: View {
    let tab: TabModel
    let model: StageModel
    @State private var finding = false

    private var options: ViewOptions { ViewOptions(tab: tab, model: model) }

    var body: some View {
        ZStack {
            StageMarks(model: model, options: options)
            if options.comparing != nil {
                CompareOverlay(tab: tab, model: model, options: options)
            }
            VStack(spacing: Spacing.s) {
                if finding {
                    FindPanel(model: model) { finding = false }
                        .transition(.move(edge: .top).combined(with: .opacity))
                }
                Spacer(minLength: 0)
                HoverLabel(model: model)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .allowsHitTesting(false)
                if let selection = model.selection {
                    SelectionCapsule(selection: selection, model: model, options: options)
                }
                if options.section != nil {
                    SectionCapsule(options: options)
                }
                if options.comparing != nil {
                    CompareCapsule(model: model, options: options)
                }
                ControlsCapsule(model: model, options: options)
            }
            .padding(Spacing.l)
            .frame(maxWidth: .infinity)
            // While comparing, the comparison says what changed, and its capsule holds the top.
            if options.comparing == nil && !finding {
                UpdatedCapsule(tab: tab, model: model, options: options)
                    .padding(Spacing.l)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
            if !finding {
                ViewCube(model: model)
                    .padding(Spacing.l)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
            }
        }
        .animation(.snappy, value: finding)
        .animation(.snappy, value: model.selection)
        .animation(.snappy, value: options.comparing)
        .background {
            Button("Find") { finding.toggle() }
                .keyboardShortcut("f", modifiers: .command)
                .hidden()
                .accessibilityHidden(true)
        }
    }
}

/// What a click would pick, named in the bottom leading corner.
private struct HoverLabel: View {
    let model: StageModel

    var body: some View {
        if let label = model.hoverLabel {
            Text(label)
                .font(.callout)
                .lineLimit(1)
                .padding(.horizontal, Spacing.m)
                .padding(.vertical, Spacing.xs)
                .glassEffect(.regular, in: .capsule)
                .allowsHitTesting(false)
                .accessibilityLabel("Under the pointer: \(label)")
        }
    }
}

/// "Updated just now", for a minute after the file changed on disk and the model reloaded, with
/// Compare when the engine keeps the version the file had before.
private struct UpdatedCapsule: View {
    let tab: TabModel
    let model: StageModel
    let options: ViewOptions
    @State private var showing = false
    @State private var comparable = false

    var body: some View {
        ZStack {
            Color.clear.frame(width: 0, height: 0)
            if showing {
                GlassCapsule {
                    HStack(spacing: Spacing.m) {
                        Label("Updated just now", systemImage: "arrow.clockwise")
                            .font(.callout)
                        if comparable, options.comparing == nil {
                            Divider().frame(height: 16)
                            Button("Compare") { options.compare(.difference) }
                                .buttonStyle(.borderless)
                                .help("Compare with the version before (⌥⌘P)")
                        }
                    }
                }
                .transition(.opacity)
            }
        }
        .animation(.easeInOut, value: showing)
        .task(id: model.updatedAt) {
            guard let at = model.updatedAt else { return }
            let left = 60 - Date().timeIntervalSince(at)
            guard left > 0 else { return }
            showing = true
            comparable = await hasPreviousVersion(tab)
            AccessibilityNotification.Announcement("Model updated").post()
            try? await Task.sleep(for: .seconds(left))
            if !Task.isCancelled { showing = false }
        }
    }
}
