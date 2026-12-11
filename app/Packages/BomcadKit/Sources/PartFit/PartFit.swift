import Design
import Engine
import Stage
import SwiftUI

/// Two parts where they meet: the clearance colours, seated and apart, a section through the
/// tightest point, and a readout of what was measured.
public struct PartFitView: View {
    private let tab: TabModel
    @State private var opening: Opening = .checking

    /// Whether the tab's view names a fit the engine can show, or a part to choose a fit for.
    enum Opening: Equatable {
        case checking
        case fit
        case choose(part: String)
    }

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        Group {
            switch opening {
            case .checking:
                Color.clear
            case .fit:
                TabStage(tab: tab) { model in
                    FitOverlay(tab: tab, stage: model)
                }
            case .choose(let part):
                FitChooser(tab: tab, part: part)
            }
        }
        .task(id: tab.current.name) { opening = await open() }
    }

    /// A fit's id or `A+B` opens on the stage; a part with no fit of that name asks what to
    /// check it against.
    private func open() async -> Opening {
        guard let name = tab.current.name, !name.contains("+") else { return .fit }
        do {
            let _: JSONValue = try await tab.engine.call(
                "view.resolve", ["project": tab.project.project, "view": ["view": "fit", "name": name]])
            return .fit
        } catch let error as EngineError where error.code == "not_found" && error.message.hasPrefix("no fit named") {
            return .choose(part: name)
        } catch {
            return .fit
        }
    }
}

/// Everything floating over a fit's stage.
struct FitOverlay: View {
    let tab: TabModel
    let stage: StageModel
    @State private var report: FitReport?
    @State private var refused: String?

    var body: some View {
        ZStack {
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
        .animation(.snappy, value: refused)
        .task(id: tab.current.name) { await follow() }
    }

    /// Keeps the readout current: asks while the measurement runs, then whenever the engine says
    /// the fit changed (a file saved, a pose chosen).
    private func follow() async {
        let events = tab.engine.events()
        await refresh()
        while !Task.isCancelled, report == nil || report?.status == "measuring" {
            try? await Task.sleep(for: .milliseconds(250))
            await refresh()
        }
        for await event in events where event.name == "fit.changed" {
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
        GlassCapsule {
            HStack(spacing: Spacing.m) {
                Picker("Pose", selection: Binding(get: { report?.pose ?? "seated" }, set: { pose in Task { await send(["do": "pose", "pose": pose]) } })) {
                    Text("Seated").tag("seated")
                    Text("Apart").tag("apart")
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .fixedSize()
                .disabled(report?.apart?.available != true && report?.pose != "apart")
                .help(report?.apart?.available == false ? (report?.apart?.why ?? "") : "Draw the part out along its pull, or back in place")
                .accessibilityLabel("Pose")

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
                    Label("Clearance colours", systemImage: "paintpalette")
                }
                .toggleStyle(.button)
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
                .help("Clearance colours on the surfaces that meet")
                .accessibilityLabel("Clearance colours")
            }
        }
        .fixedSize()
    }
}
