import Design
import Engine
import Stage
import SwiftUI

/// A sliced print played layer by layer, with the Print button.
public struct PartPrintView: View {
    private let tab: TabModel
    @Environment(\.requests) private var requests
    @State private var resolved: Loadable<PrintResolution> = .loading

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        Group {
            switch resolved {
            case .loading:
                StageStudio().ignoresSafeArea()
            case .failed(let error):
                FailureState("Couldn't show \(tab.current.name ?? "the print")", error: error)
            case .loaded(let view) where view.printFile == nil:
                NoSliceView(resolution: view)
                    .onAppear { tab.agentNote = view.brief(info: nil) }
                    .onDisappear {
                        if tab.agentNote == view.brief(info: nil) { tab.agentNote = nil }
                    }
            case .loaded(let view):
                TabStage(tab: tab) { stage in
                    PrintOverlay(tab: tab, stage: stage, resolution: view)
                }
            }
        }
        .task(id: selection) { await resolve() }
    }

    private var selection: ViewSpec {
        ViewSpec(view: tab.current.view, name: tab.current.name, options: tab.current.options.filter {
            ["component", "solid", "plate"].contains($0.key)
        })
    }

    private func resolve() async {
        let view = selection
        guard view.view == "print" else { return }
        if let previous = resolved.value, previous.view.name == view.name,
           previous.view.options["component"] == view.options["component"],
           previous.view.options["solid"] == view.options["solid"],
           previous.view.options["plate"] == view.options["plate"] { return }
        resolved = .loading
        do {
            let result = try await (requests ?? .engine(tab.engine)).call(
                "view.resolve", ["project": .string(tab.project.project), "view": .object(view.object)], as: PrintResolution.self)
            guard !Task.isCancelled, view == selection else { return }
            // Keep the exact component in shared links and the agent's current view.
            var options = tab.current.options
            for key in ["component", "plate"] { options[key] = result.view.options[key] }
            if options != tab.current.options { tab.update(options: options) }
            resolved = .loaded(result)
        } catch {
            guard !Task.isCancelled else { return }
            resolved = .failed(EngineError(error))
        }
    }
}

struct NoSliceView: View {
    let resolution: PrintResolution

    var body: some View {
        ZStack {
            StageStudio().ignoresSafeArea()
            ContentUnavailableView {
                Label("Not sliced yet", systemImage: "printer")
            } description: {
                if resolution.model != nil || resolution.project != nil {
                    Text("Open \(resolution.title) in a slicer. Save the sliced file in this project to preview its layers here.")
                } else {
                    Text("Ask your agent to add a printable model or a sliced file for \(resolution.title).")
                }
            } actions: {
                SlicerButton(resolution: resolution)
            }
            .padding(Spacing.xl)
            .glassEffect(.regular, in: .rect(cornerRadius: Spacing.xl))
            .frame(maxWidth: 420)
            .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Everything floating over a print stage: the summary, the layer slider and the dock.
struct PrintOverlay: View {
    let tab: TabModel
    let stage: StageModel
    let resolution: PrintResolution
    @State private var note: String?
    @State private var playback: PrintPlayback

    init(tab: TabModel, stage: StageModel, resolution: PrintResolution) {
        self.resolution = resolution
        self.tab = tab
        self.stage = stage
        _playback = State(initialValue: PrintPlayback(stage: stage))
    }

    var body: some View {
        ZStack {
            if let info = playback.info {
                // The rail stands between the top and the dock, which grows when its legend wraps.
                VStack(spacing: Spacing.s) {
                    HStack(alignment: .top, spacing: Spacing.m) {
                        PrintSummary(info: info, tab: tab, resolution: resolution)
                            .padding(.trailing, info.needsReslice ? 0 : 90)
                            .frame(maxWidth: .infinity, alignment: .topLeading)
                            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: {
                                stage.framingInsets.top = $0 + 2 * Spacing.l
                            }
                        LayerRail(playback: playback, layers: info.layers)
                            .frame(maxHeight: .infinity)
                            // Reserve room for the layer number as it gains digits during playback.
                            .onGeometryChange(for: CGFloat.self) { max(56, $0.size.width) } action: {
                                stage.framingInsets.trailing = $0 + 2 * Spacing.l
                            }
                    }
                    .frame(maxHeight: .infinity)
                    PrintDock(playback: playback, info: info)
                        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: {
                            stage.framingInsets.bottom = $0 + 2 * Spacing.l
                        }
                }
                .padding(Spacing.l)
                Group {
                    if info.recording {
                        SlicerButton(resolution: resolution)
                    } else if !info.needsReslice {
                        PrintButton(file: URL(fileURLWithPath: info.file))
                    }
                }
                .controlSize(.large)
                .tint(Palette.enamel)
                .padding(Spacing.l)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
            } else if let reading = playback.reading {
                GlassCapsule {
                    ProgressView(value: reading) {
                        Text("Reading the plate")
                    }
                    .progressViewStyle(.linear)
                    .frame(width: 220)
                }
                .padding(Spacing.l)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
            }
        }
        .background { PrintKeys(playback: playback) }
        .onAppear { playback.start() }
        .onChange(of: playback.info, initial: true) { _, info in
            guard let info, resolution.printFile == info.file else { return }
            note = resolution.brief(info: info)
            tab.agentNote = note
        }
        .onDisappear {
            if tab.agentNote == note { tab.agentNote = nil }
        }
        .task(id: stage.isLoading) {
            if !stage.isLoading && stage.failure == nil && stage.isShowing { await playback.loaded() }
        }
    }
}

/// Space plays and pauses; the arrow keys step a layer.
private struct PrintKeys: View {
    let playback: PrintPlayback

    var body: some View {
        Group {
            Button("Play or Pause") { playback.togglePlay() }
                .keyboardShortcut(.space, modifiers: [])
            Button("Next Layer") { playback.step(1) }
                .keyboardShortcut(.upArrow, modifiers: [])
            Button("Next Layer") { playback.step(1) }
                .keyboardShortcut(.rightArrow, modifiers: [])
            Button("Previous Layer") { playback.step(-1) }
                .keyboardShortcut(.downArrow, modifiers: [])
            Button("Previous Layer") { playback.step(-1) }
                .keyboardShortcut(.leftArrow, modifiers: [])
        }
        .hidden()
        .accessibilityHidden(true)
    }
}
