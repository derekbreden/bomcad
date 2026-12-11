import Design
import Engine
import SwiftUI

/// Hosts a stage for a tab: shows the tab's current view, keeps the tab's link, picture and
/// pick hooks pointed at it, and shows waiting and failure states.
public struct TabStage<Overlay: View>: View {
    private let tab: TabModel
    private let overlay: (StageModel) -> Overlay

    public init(tab: TabModel, @ViewBuilder overlay: @escaping (StageModel) -> Overlay) {
        self.tab = tab
        self.overlay = overlay
    }

    public var body: some View {
        TabStageHost(tab: tab, overlay: overlay).id(tab.id)
    }
}

extension TabStage where Overlay == EmptyView {
    /// A stage with nothing over it.
    public init(tab: TabModel) {
        self.init(tab: tab) { _ in EmptyView() }
    }
}

/// The keys of a view that place the camera.
let cameraKeys: Set<String> = ["camera", "cam", "up", "target", "distance", "span"]

private struct TabStageHost<Overlay: View>: View {
    let tab: TabModel
    let overlay: (StageModel) -> Overlay
    @State private var model: StageModel?
    /// The view last handed to the stage, and the view the stage last wrote back to the tab.
    @State private var shown: ViewSpec?
    @State private var written: ViewSpec?

    var body: some View {
        ZStack {
            StageBackdrop()
                .ignoresSafeArea()
            if let model {
                StageView(model: model)
                    .ignoresSafeArea()
                    .opacity(model.hasDrawn ? 1 : 0)
                StageStatus(model: model, name: tab.current.name ?? "the model") {
                    show(tab.current, keepCamera: false)
                }
                if model.failure == nil {
                    overlay(model)
                }
            }
        }
        .onAppear(perform: start)
        .onDisappear(perform: stop)
        .onChange(of: tab.current) { _, view in
            guard view != written else { return }
            let keep = shown.map { keepsCamera(from: $0, to: view) } ?? false
            show(view, keepCamera: keep)
        }
        .onChange(of: model?.selection?.pick) { _, pick in
            tab.pick = pick
        }
    }

    private func start() {
        if model == nil {
            let model = StageModel(engine: tab.engine)
            model.project = tab.project.project
            self.model = model
            model.onSettle = { [weak model] in
                guard let model else { return }
                writeBack(model)
            }
        }
        guard let model else { return }
        tab.stageState = { [weak model] in model?.isShowing == true ? model?.state() : nil }
        tab.stagePicture = { [weak model] width, height in
            await model?.png(size: CGSize(width: width, height: height))
        }
        show(tab.current, keepCamera: false)
    }

    private func stop() {
        tab.stageState = nil
        tab.stagePicture = nil
        tab.pick = nil
    }

    private func show(_ view: ViewSpec, keepCamera: Bool) {
        guard let model else { return }
        shown = view
        model.show(project: tab.project.project, view: view, keepCamera: keepCamera)
    }

    /// Writes the stage as it stands into the tab, without a step to go back to.
    private func writeBack(_ model: StageModel) {
        guard model.isShowing, model.failure == nil else { return }
        let options = model.standing(over: tab.current.options)
        guard options != tab.current.options else { return }
        var next = tab.current
        next.options = options
        written = next
        shown = next
        tab.update(options: options)
    }

    /// Whether showing `next` after `previous` leaves the camera where the person put it: the
    /// same thing, and a camera the new view does not set otherwise.
    private func keepsCamera(from previous: ViewSpec, to next: ViewSpec) -> Bool {
        guard next.showsSameThing(as: previous) else { return false }
        return cameraKeys.allSatisfy { next.options[$0] == nil || next.options[$0] == previous.options[$0] }
    }
}

/// What the stage is waiting for, or why it failed in the engine's words.
private struct StageStatus: View {
    let model: StageModel
    let name: String
    let retry: () -> Void

    var body: some View {
        if let failure = model.failure {
            FailureState("Couldn't show \(name)", error: failure, retry: retry)
                .background(.regularMaterial, in: .rect(cornerRadius: Radius.selection))
                .fixedSize()
        } else if model.isLoading {
            GlassCapsule {
                HStack(spacing: Spacing.s) {
                    ProgressView().controlSize(.small)
                    Text(model.isReadingStep ? "Reading the STEP file…" : "Loading \(name)")
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            .padding(.top, Spacing.m)
            .accessibilityElement(children: .combine)
        }
    }
}
