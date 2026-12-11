import Design
import Engine
import Stage
import SwiftUI

/// Two parts where they meet: the clearance colours, seated and apart, a section through the
/// tightest point, and a readout of what was measured. A part named by itself opens on its first
/// declared fit; a part with none is shown alone, with a list of what to check it against.
public struct PartFitView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        TabStage(tab: tab) { model in
            FitOverlay(tab: tab, stage: model)
        }
    }
}

/// What `view.resolve` says of a fit view: whether it shows a fit of two sides, and, for a part
/// named by itself, the fits declared for it.
struct FitResolution: Decodable, Equatable, Sendable {
    struct Stage: Decodable, Equatable, Sendable {
        let fit: JSONValue?
    }

    let stage: Stage?
    let fits: [FitChoices.Named]?

    /// Whether the stage shows two sides meeting, rather than one part by itself.
    var showsFit: Bool { stage?.fit.map { $0 != .null } ?? false }
}

/// Everything floating over a fit's stage.
struct FitOverlay: View {
    let tab: TabModel
    let stage: StageModel
    @State private var resolution: FitResolution?
    @State private var report: FitReport?
    @State private var refused: String?

    var body: some View {
        ZStack {
            if let resolution, !resolution.showsFit, let part = tab.current.name {
                FitChooser(tab: tab, part: part)
                    .padding(Spacing.l)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else {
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
        .task(id: tab.current.name) { await follow() }
    }

    /// Keeps the readout current: asks while the measurement runs, then whenever the engine says
    /// the fit changed (a file saved, a pose chosen). A part shown by itself has no readout.
    private func follow() async {
        let events = tab.engine.events()
        resolution = try? await tab.engine.call(
            "view.resolve", ["project": tab.project.project, "view": ["view": "fit", "name": tab.current.name ?? ""]], as: FitResolution.self)
        guard resolution?.showsFit != false else { return }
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
        guard let data = try? JSONEncoder().encode(value), let next = try? FitReport.decode(data) else { return }
        if next != report { report = next }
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
                .disabled(report?.state == nil)
                .help("Cut through the tightest point")

                Toggle(isOn: Binding(get: { report?.map ?? true }, set: { on in Task { await send(["do": "map", "on": on]) } })) {
                    Label("Clearance", systemImage: "paintpalette")
                }
                .toggleStyle(StageToolStyle())
                .help("Clearance colours on the surfaces that meet")
            }
        }
        .fixedSize()
    }
}
