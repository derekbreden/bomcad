import Design
import Engine
import PartPrint
import Stage
import SwiftUI

/// One check: what it says, whether it holds, what was measured against what was meant, and
/// its evidence on a stage.
struct CheckPage: View {
    let tab: TabModel
    let id: String
    @Environment(\.requests) private var injected
    @State private var check: Loadable<ChecksList.Check?> = .loading
    @State private var running = false
    @State private var runFailure: EngineError?

    private var requests: PageRequests { PageRequests(injected: injected, tab: tab) }

    var body: some View {
        Group {
            switch check {
            case .loading:
                Waiting("Reading the check")
            case .failed(let error):
                FailureState("Couldn't read the check", error: error) { Task { await reload(clearing: true) } }
            case .loaded(nil):
                EmptyState(
                    "No check named “\(id)”", systemImage: "checkmark.circle",
                    message: "The project lists no check with this id; the Checks page lists the ones it has.")
            case .loaded(let check?):
                content(check)
            }
        }
        .task { await reload(clearing: false) }
        .onProjectChanged(tab) { await reload(clearing: false) }
        .onChecksChanged(tab) { await reload(clearing: false) }
    }

    private func content(_ check: ChecksList.Check) -> some View {
        VStack(spacing: 0) {
            CheckHeader(tab: tab, check: check, running: running, failure: runFailure, run: run)
                .padding(Spacing.l)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let view = stageView(of: check) {
                Divider()
                EvidenceStage(tab: tab, view: view)
            } else {
                Spacer(minLength: 0)
            }
        }
    }

    private func reload(clearing: Bool) async {
        if clearing { check = .loading }
        do {
            let reply: ChecksList = try await requests.current.call("checks.list", ["project": requests.project])
            check = .loaded(reply.checks.first { $0.id == id })
        } catch is CancellationError {
        } catch {
            if check.value == nil { check = .failed(EngineError(error)) }
        }
    }

    private func run() {
        guard !running else { return }
        running = true
        runFailure = nil
        Task {
            defer { running = false }
            do {
                let reply: ChecksList = try await requests.current.call("check.run", ["project": requests.project, "id": .string(id)])
                if let measured = reply.checks.first(where: { $0.id == id }) {
                    check = .loaded(measured)
                    AccessibilityNotification.Announcement(measured.state.title).post()
                }
            } catch {
                runFailure = EngineError(error)
            }
        }
    }
}

private struct CheckHeader: View {
    let tab: TabModel
    let check: ChecksList.Check
    let running: Bool
    let failure: EngineError?
    let run: () -> Void

    private var title: some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
            StateMark(check.state)
                .font(.title2)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(check.title)
                    .font(.title2.weight(.semibold))
                    .textSelection(.enabled)
                Text(check.state.title)
                    .foregroundStyle(check.state == .pass ? AnyShapeStyle(.secondary) : AnyShapeStyle(check.state.tint))
            }
        }
    }

    private var actions: some View {
        HStack(spacing: Spacing.s) {
            if running {
                ProgressView().controlSize(.small)
                Text("Measuring…").foregroundStyle(.secondary)
            }
            Button("Run Again", action: run)
                .disabled(running)
                .keyboardShortcut("r", modifiers: .command)
                .help("Measure this check now")
            if let view = stageView(of: check) {
                Menu {
                    Button("Open in New Tab") { tab.openTab(view) }
                    Button("Copy Link") { tab.copyLink(view) }
                } label: {
                    Text(openTitle(for: view))
                } primaryAction: {
                    open(view, in: tab, ClickIntent.current)
                }
                .fixedSize()
            }
            if check.kind == "print", let print = stageView(of: check), let name = print.name {
                Button("Open in 3D") { open(ViewSpec(view: "3d", name: name), in: tab, ClickIntent.current) }
                    .help("Show the part's model")
            }
            if check.kind == "print", check.state == .fail, let view = stageView(of: check) {
                ResliceButton(tab: tab, view: view)
            } else if let model = evidenceFile(of: check, "model") {
                Button("Reveal in Finder") {
                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: tab.project.root).appending(path: model)])
                }
                .help("Show the model file to slice in Finder")
            }
        }
        .fixedSize()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: Spacing.l) {
                    title.fixedSize()
                    Spacer(minLength: 0)
                    actions
                }
                VStack(alignment: .leading, spacing: Spacing.s) {
                    title.fixedSize(horizontal: false, vertical: true)
                    actions
                }
            }
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: Spacing.m, verticalSpacing: Spacing.xs) {
                if let measured = check.measurementSummary {
                    KeyValueRow("Measured", value: measured)
                }
                if let meant = check.meant?.lineText {
                    KeyValueRow("Target", value: meant)
                }
                if check.state == .unmeasured, let reason = check.reason {
                    KeyValueRow("Why not", value: reason)
                }
                let lines = evidenceLines(of: check)
                if !lines.isEmpty {
                    KeyValueRow("Found") {
                        VStack(alignment: .leading, spacing: Spacing.xxs) {
                            ForEach(Array(lines.prefix(12).enumerated()), id: \.offset) { _, line in
                                Text(line).numberRole().textSelection(.enabled)
                            }
                            if lines.count > 12 {
                                Text("and \(lines.count - 12) more").foregroundStyle(.secondary)
                            }
                        }
                    }
                }
            }
            if let failure {
                Label {
                    Text(failure.description).textSelection(.enabled)
                } icon: {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Palette.warning)
                }
                .font(.callout)
            }
        }
    }
}

/// A stage of its own showing a view that is not the tab's: a check's evidence.
private struct EvidenceStage: View {
    let tab: TabModel
    let view: ViewSpec
    @State private var model: StageModel?

    var body: some View {
        ZStack {
            StageBackdrop()
            if let model {
                StageView(model: model)
                if model.isLoading {
                    ProgressView("Drawing the evidence")
                        .padding(Spacing.m)
                        .glassEffect(.regular, in: .rect(cornerRadius: Radius.selection))
                } else if let failure = model.failure {
                    GlassCapsule {
                        Label(failure.message, systemImage: "exclamationmark.triangle")
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onAppear {
            if model == nil { model = StageModel(engine: tab.engine) }
            model?.show(project: tab.project.project, view: view)
        }
        .onChange(of: view) { _, view in
            model?.show(project: tab.project.project, view: view, keepCamera: true)
        }
        .onChange(of: model?.isLoading) { was, now in
            guard was == true, now == false, view.options["cam"] == nil, view.options["camera"] == nil else { return }
            Task { _ = try? await model?.command(["do": "frame"]) }
        }
    }
}
