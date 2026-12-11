import Design
import Engine
import Stage
import SwiftUI

/// A sliced print played layer by layer, with the Print button.
public struct PartPrintView: View {
    private let tab: TabModel
    @Environment(\.requests) private var requests
    @State private var resolved: Loadable<ResolvedView> = .loading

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
                NoSliceView(title: view.title, model: view.sceneFile.map(URL.init(fileURLWithPath:)))
            case .loaded:
                TabStage(tab: tab) { stage in
                    PrintOverlay(tab: tab, stage: stage)
                }
            }
        }
        .task(id: tab.current.name) { await resolve() }
    }

    private func resolve() async {
        let view = ViewSpec(view: tab.current.view, name: tab.current.name)
        do {
            resolved = .loaded(
                try await (requests ?? .engine(tab.engine)).call(
                    "view.resolve", ["project": .string(tab.project.project), "view": .object(view.object)], as: ResolvedView.self))
        } catch {
            resolved = .failed(EngineError(error))
        }
    }
}

extension ResolvedView {
    /// The sliced file the stage plays, when the view has one.
    var printFile: String? {
        guard case .object(let stage) = stage, case .object(let print)? = stage["print"] else { return nil }
        return print["file"]?.string
    }
}

/// A part with no sliced file: says so, and offers to open its model in a slicer.
struct NoSliceView: View {
    let title: String
    let model: URL?
    @State private var slicers: [PrintTarget] = []
    @State private var failure: String?

    var body: some View {
        ZStack {
            StageStudio().ignoresSafeArea()
            ContentUnavailableView {
                Label("Not sliced yet", systemImage: "printer")
            } description: {
                Text("\(title) has no sliced file. Slice its model to see the toolpaths here.")
            } actions: {
                if let model {
                    if slicers.isEmpty {
                        Button("Reveal Model in Finder") { PrintTargets.reveal(model) }
                    } else {
                        ForEach(slicers) { slicer in
                            Button("Open in \(slicer.name)") { open(model, in: slicer) }
                        }
                    }
                }
            }
            .padding(Spacing.xl)
            .glassEffect(.regular, in: .rect(cornerRadius: Spacing.xl))
            .fixedSize()
        }
        .task { slicers = PrintTargets.slicers(of: PrintTargets.installed()) }
        .alert(failure ?? "", isPresented: Binding(get: { failure != nil }, set: { if !$0 { failure = nil } })) {
            Button("OK") { failure = nil }
        }
    }

    private func open(_ file: URL, in slicer: PrintTarget) {
        Task {
            do {
                try await PrintTargets.open(file, in: slicer)
            } catch {
                failure = "Couldn't open the model in \(slicer.name)."
            }
        }
    }
}

/// Everything floating over a print stage: the summary, the layer slider and the dock.
struct PrintOverlay: View {
    let tab: TabModel
    let stage: StageModel
    @State private var playback: PrintPlayback

    init(tab: TabModel, stage: StageModel) {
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
                        PrintSummary(info: info, tab: tab)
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
