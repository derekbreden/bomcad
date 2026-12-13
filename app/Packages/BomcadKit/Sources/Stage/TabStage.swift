import Design
import Engine
import SwiftUI

/// Hosts a stage for a tab: shows the tab's current view, keeps the tab's link, picture and
/// pick hooks pointed at it, and shows waiting and failure states.
///
/// The model is drawn in, framed for and handled within the part of the content area that is
/// clear of the toolbar, the sidebar and Details; the studio behind it runs on under them.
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

/// The studio continues past the Metal layer beneath the window's translucent controls.
public struct StageStudio: View {
    @Environment(\.colorScheme) private var appearance

    public init() {}

    public var body: some View {
        let dark = appearance == .dark
        GeometryReader { proxy in
            RadialGradient(
                stops: [
                    .init(color: (dark ? Palette.stageDarkTop : Palette.stageTop).color, location: 0),
                    .init(color: (dark ? Palette.stageDarkMiddle : Palette.stageMiddle).color, location: 0.5),
                    .init(color: (dark ? Palette.stageDarkEdge : Palette.stageEdge).color, location: 1),
                ],
                center: .top,
                startRadius: 0,
                endRadius: max(1, hypot(proxy.size.width / 2, proxy.size.height))
            )
        }
        .accessibilityHidden(true)
    }
}

/// The camera each of a tab's stage modes (3D, Print, Fit) last had for the thing the tab shows,
/// so switching modes and back finds each where it was left.
@MainActor
final class ModeCameras {
    /// The stage that answers for the tab now: the one shown last.
    weak var owner: StageModel?
    /// The thing the cameras are of; another thing forgets them.
    private var name: String?
    private var cameras: [String: [String: JSONValue]] = [:]
    private static let byTab = NSMapTable<TabModel, ModeCameras>.weakToStrongObjects()

    static func of(_ tab: TabModel) -> ModeCameras {
        if let kept = byTab.object(forKey: tab) { return kept }
        let made = ModeCameras()
        byTab.setObject(made, forKey: tab)
        return made
    }

    /// `view` with the camera its mode last had for the same thing, when it places none itself.
    func recalled(_ view: ViewSpec) -> ViewSpec {
        guard view.name == name, !cameraKeys.contains(where: { view.options[$0] != nil }),
            let camera = cameras[view.view]
        else { return view }
        var view = view
        view.options.merge(camera) { own, _ in own }
        return view
    }

    /// Keeps the camera of `state`, the view as a stage of mode `state.view` has it now.
    func remember(_ state: ViewSpec) {
        if state.name != name {
            name = state.name
            cameras = [:]
        }
        let camera = state.options.filter { cameraKeys.contains($0.key) }
        if !camera.isEmpty { cameras[state.view] = camera }
    }
}

private struct TabStageHost<Overlay: View>: View {
    let tab: TabModel
    let overlay: (StageModel) -> Overlay
    @State private var model: StageModel?
    /// The view last handed to the stage, and the view the stage last wrote back to the tab.
    @State private var shown: ViewSpec?
    @State private var written: ViewSpec?
    /// The studio's frame and the stage's, in the window.
    @State private var studio: CGRect = .zero
    @State private var area: CGRect = .zero

    var body: some View {
        ZStack {
            StageStudio()
                .ignoresSafeArea()
                .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { studio = $0 }
            if let model {
                StageView(model: model, backdrop: backdrop)
                    .opacity(model.hasDrawn && model.failure == nil ? 1 : 0)
                    .allowsHitTesting(model.failure == nil)
                    .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { area = $0 }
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
        .onChange(of: model?.selection) { _, picked in
            syncSelection(picked, box: currentBox)
        }
        .onChange(of: model?.camera) { _, camera in
            let box = camera?.box.map {
                BoundingBoxMm(min: [$0.min.x, $0.min.y, $0.min.z], max: [$0.max.x, $0.max.y, $0.max.z])
            }
            tab.stageBox = box
            syncSelection(model?.selection, box: box)
        }
    }

    private var currentBox: BoundingBoxMm? {
        model?.camera?.box.map {
            BoundingBoxMm(min: [$0.min.x, $0.min.y, $0.min.z], max: [$0.max.x, $0.max.y, $0.max.z])
        }
    }

    private func syncSelection(_ picked: StagePick?, box: BoundingBoxMm?) {
        tab.pick = picked?.pick
        tab.selection = picked.map {
            SelectionDetails(
                solid: $0.solid,
                part: $0.part,
                faceIndex: $0.face,
                mode: $0.mode,
                pointMm: $0.point,
                label: $0.label,
                pick: $0.pick,
                box: box
            )
        }
    }

    /// The studio, from the stage's top-left corner, once both have a size.
    private var backdrop: CGRect? {
        guard studio.width > 0, studio.height > 0, area.width > 0 else { return nil }
        return CGRect(x: area.minX - studio.minX, y: area.minY - studio.minY, width: studio.width, height: studio.height)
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
        ModeCameras.of(tab).owner = model
        tab.stageState = { [weak model] in model?.isShowing == true ? model?.state() : nil }
        tab.stagePicture = { [weak model] width, height in
            await model?.png(size: CGSize(width: width, height: height))
        }
        show(ModeCameras.of(tab).recalled(tab.current), keepCamera: false)
    }

    private func stop() {
        let memory = ModeCameras.of(tab)
        if let model, model.isShowing, model.failure == nil, !model.isLoading {
            memory.remember(model.state())
        }
        // The stage of the mode switched to may have taken the tab's hooks already.
        guard memory.owner == nil || memory.owner === model else { return }
        tab.stageState = nil
        tab.stagePicture = nil
        tab.pick = nil
        tab.selection = nil
        tab.stageBox = nil
    }

    private func show(_ view: ViewSpec, keepCamera: Bool) {
        guard let model else { return }
        shown = view
        if let filePath = view.options["file"]?.string {
            model.show(file: URL(fileURLWithPath: filePath))
        } else {
            model.show(project: tab.project.project, view: view, keepCamera: keepCamera)
        }
    }

    /// Writes the stage as it stands into the tab, without a step to go back to.
    private func writeBack(_ model: StageModel) {
        guard model.isShowing, model.failure == nil, shown?.showsSameThing(as: tab.current) == true else { return }
        let options = model.standing(over: tab.current.options)
        guard options != tab.current.options else { return }
        var next = tab.current
        next.options = options
        written = next
        shown = next
        tab.update(options: options)
        ModeCameras.of(tab).remember(next)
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
                .frame(maxWidth: 460)
                .fixedSize(horizontal: false, vertical: true)
                .background(.regularMaterial, in: .rect(cornerRadius: Radius.selection))
        } else if model.isLoading {
            GlassCapsule {
                HStack(spacing: Spacing.s) {
                    ProgressView().controlSize(.small)
                        .accessibilityHidden(true)
                    Text(model.isReadingStep ? "Reading the STEP file…" : "Loading \(name)")
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            .padding(.top, Spacing.m)
        }
    }
}
