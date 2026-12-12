import Design
import Engine
import Stage
import SwiftUI

/// Two parts where they meet: the clearance colours, seated and apart, a section through the
/// tightest point, and a readout of what was measured. Open a declared fit or
/// pick the two sides directly in this assembly.
public struct PartFitView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        TabStage(tab: tab) { model in
            FitOverlay(tab: tab, stage: model)
                .id(FitPair(tab.current))
        }
    }
}

/// What `view.resolve` says of a fit view: whether it shows a fit of two sides, and, for a part
/// named by itself, the fits declared for it.
struct FitResolution: Decodable, Equatable, Sendable {
    struct Stage: Decodable, Equatable, Sendable {
        struct Sides: Decodable, Equatable, Sendable {
            let a: [String]
            let b: [String]
        }

        let fit: Sides?
        let solids: [String]
    }

    let stage: Stage?
    let fits: [FitChoices.Named]?

    var showsFit: Bool { stage?.fit != nil }

    func matches(_ report: FitReport) -> Bool {
        guard let fit = stage?.fit else { return false }
        return report.a == fit.a && report.b == fit.b
    }
}

/// Everything floating over a fit's stage.
struct FitOverlay: View {
    let tab: TabModel
    let stage: StageModel
    @Environment(FitWorkspace.self) private var workspace: FitWorkspace?
    @State private var measurement: FitMeasurement
    @State private var resolution: FitResolution?
    @State private var refused: String?
    @State private var error: EngineError?

    init(tab: TabModel, stage: StageModel) {
        self.tab = tab
        self.stage = stage
        _measurement = State(initialValue: FitMeasurement(tabID: tab.id, view: tab.current))
    }

    private var report: FitReport? { measurement.report }

    var body: some View {
        ZStack {
            if let error {
                FailureState("Couldn't open this fit", error: error)
                    .padding(Spacing.l)
            } else if let resolution, !resolution.showsFit {
                FitChooser(tab: tab, stage: stage, selection: resolution.stage?.solids ?? [])
                    .padding(Spacing.l)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
            } else if resolution?.showsFit == true {
                ReadoutPanel(tab: tab, report: report, frameTightest: { await send(["do": "frame", "on": "tightest"]) })
                    .padding(Spacing.l)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                VStack(spacing: Spacing.s) {
                    Spacer(minLength: 0)
                    if let refused {
                        GlassCapsule { Text(refused).font(.callout) }
                            .transition(.opacity)
                    }
                    FitControls(report: report, send: send)
                }
                .padding(Spacing.l)
                .frame(maxWidth: .infinity)
            }
        }
        .animation(.snappy, value: refused)
        .onAppear { workspace?.active = measurement }
        .task(id: stage.isLoading) {
            guard !stage.isLoading else {
                measurement.report = nil
                return
            }
            await follow()
        }
        .onChange(of: report) { _, report in
            guard measurement.matches(tabID: tab.id, view: tab.current) else { return }
            tab.agentNote = report.flatMap(FitWords.agentNote)
        }
        .onDisappear {
            if workspace?.active === measurement { workspace?.active = nil }
            if let note = report.flatMap(FitWords.agentNote), tab.agentNote == note { tab.agentNote = nil }
        }
    }

    /// Keeps the readout current: asks while the measurement runs, then whenever the engine says
    /// the fit changed (a file saved, a pose chosen). A part shown by itself has no readout.
    private func follow() async {
        let events = tab.engine.events()
        do {
            let resolved = try await tab.engine.call(
                "view.resolve", ["project": tab.project.project, "view": tab.current.object.mapValues(\.any)], as: FitResolution.self)
            guard !Task.isCancelled else { return }
            resolution = resolved
            error = nil
            guard resolved.showsFit else { return }
        } catch {
            if !Task.isCancelled { self.error = EngineError(error) }
            return
        }
        await refresh()
        while !Task.isCancelled, report == nil || report?.status == "measuring" {
            try? await Task.sleep(for: .milliseconds(250))
            await refresh()
        }
        for await event in events where event.name == "fit.changed" && stage.owns(event) {
            await refresh()
        }
    }

    private func refresh() async {
        guard let value = try? await stage.command(["do": "fit.report"]) else { return }
        take(value)
    }

    private func take(_ value: JSONValue) {
        guard !Task.isCancelled, !stage.isLoading, measurement.matches(tabID: tab.id, view: tab.current),
            let data = try? JSONEncoder().encode(value), var next = try? FitReport.decode(data),
            resolution?.matches(next) == true
        else { return }
        if tab.current.options["fixed"] != nil { next.meant = [] }
        if next != report { measurement.report = next }
    }

    /// Tells the stage something; what it answers is the readout, or why it refused.
    private func send(_ command: [String: Any]) async {
        do {
            take(try await stage.command(command))
            refused = nil
        } catch let error as EngineError {
            refused = error.message
            try? await Task.sleep(for: .seconds(4))
            if refused == error.message { refused = nil }
        } catch {
            refused = "\(error)"
        }
    }
}

/// Bottom centre: Seated or Apart, the section, and the clearance map.
struct FitControls: View {
    let report: FitReport?
    let send: ([String: Any]) async -> Void

    var body: some View {
        ViewThatFits(in: .horizontal) {
            controls.labelStyle(.titleAndIcon).fixedSize()
            controls.labelStyle(.titleOnly).fixedSize()
            controls.labelStyle(.iconOnly).fixedSize()
        }
    }

    private var controls: some View {
        GlassCapsule {
            HStack(spacing: Spacing.m) {
                StageSegments(
                    "Pose", help: report?.apart?.available == false ? (report?.apart?.why ?? "") : "Draw the part out along its pull, or back in place",
                    selection: Binding(get: { report?.pose ?? "seated" }, set: { pose in Task { await send(["do": "pose", "pose": pose]) } }),
                    choices: [("seated", "Seated"), ("apart", "Apart")])
                .disabled(report?.apart?.available != true && report?.pose != "apart")

                Divider().frame(height: 18)

                Menu {
                    Picker("Section", selection: Binding(get: { report?.section ?? "off" }, set: { which in Task { await send(["do": "section", "section": which]) } })) {
                        Text("No section").tag("off")
                        Text("Through the tightest point").tag("first")
                        if (report?.sections ?? 0) > 1 {
                            Text("At right angles to that").tag("second")
                        }
                        if report?.section == "plane" {
                            Text("As the link placed it").tag("plane")
                        }
                    }
                    .pickerStyle(.inline)
                } label: {
                    Label("Section", systemImage: "square.split.1x2")
                }
                .menuStyle(.button)
                .buttonStyle(.borderless)
                .fixedSize()
                .disabled((report?.sections ?? 0) == 0 && report?.section != "plane")
                .help("Cut through the tightest point")

                Toggle(isOn: Binding(get: { report?.map ?? true }, set: { on in Task { await send(["do": "map", "on": on]) } })) {
                    Label("Clearance", systemImage: "paintpalette")
                }
                .toggleStyle(StageToolStyle())
                .disabled(report?.meets == false)
                .help("Clearance colours on the surfaces that meet")

                Button("Frame pair", systemImage: "viewfinder") {
                    Task { await send(["do": "frame", "on": "parts"]) }
                }
                .buttonStyle(.borderless)
                .disabled(report?.status != "measured")
                .help("Show both solids after locating a gap")
            }
        }
        .fixedSize()
    }
}
