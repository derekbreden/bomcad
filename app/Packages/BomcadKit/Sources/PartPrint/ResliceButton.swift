import AppKit
import Design
import Engine
import SwiftUI

public struct StaleSliceNotice: View {
    let tab: TabModel
    let evidence: String

    public init(tab: TabModel, evidence: String) {
        self.tab = tab
        self.evidence = evidence
    }

    public var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: Spacing.m) { message.fixedSize(); action }
            VStack(alignment: .leading, spacing: Spacing.s) { message; action }
        }
    }

    private var message: some View {
        Label {
            Text("Slice out of date")
        } icon: {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Palette.warning)
        }
        .font(.callout.weight(.medium))
        .help(evidence)
    }

    private var action: some View {
        ResliceButton(tab: tab, view: tab.current).controlSize(.small)
    }
}

public struct ResliceButton: View {
    let tab: TabModel
    let view: ViewSpec
    @State private var issue: String?
    @State private var source: URL?
    @State private var slicer: PrintTarget?

    public init(tab: TabModel, view: ViewSpec) {
        self.tab = tab
        self.view = view
    }

    private var key: String {
        tab.project.project + "/" + (view.options["component"]?.string ?? view.name ?? "")
    }

    public var body: some View {
        let busy = SliceJobs.shared.running.contains(key)
        Button {
            let id = key
            guard SliceJobs.shared.running.insert(id).inserted else { return }
            Task {
                defer { SliceJobs.shared.running.remove(id) }
                await start()
            }
        } label: {
            if busy {
                HStack {
                    ProgressView().controlSize(.small)
                    Text("Slicing…")
                }
            } else {
                Label("Re-slice", systemImage: "arrow.triangle.2.circlepath")
            }
        }
        .fixedSize()
        .buttonStyle(.borderedProminent)
        .tint(Palette.enamel)
        .disabled(busy)
        .help("Rebuild this plate from the current model with its saved Bambu Studio settings")
        .alert("Couldn’t re-slice automatically", isPresented: Binding(get: { issue != nil }, set: { if !$0 { issue = nil } })) {
            if let source {
                if let slicer {
                    Button("Open in \(slicer.name)…") {
                        Task {
                            do { try await PrintTargets.open(source, in: slicer) }
                            catch { NSApp.presentError(error) }
                        }
                    }
                }
                Button("Show in Finder") { PrintTargets.reveal(source) }
            }
            Button("Close", role: .cancel) {}
        } message: { Text(issue ?? "") }
    }

    private func start() async {
        let project = tab.project
        let targets = PrintTargets.slicers(of: PrintTargets.installed())
        slicer = PrintTargets.main(of: targets, chosen: UserDefaults.standard.string(forKey: PrintTargets.choiceKey))
        source = nil
        do {
            let selection = view.options.filter { ["component", "solid", "plate"].contains($0.key) }
            let spec = ViewSpec(view: "print", name: view.name, options: selection)
            let plate = try await tab.engine.call("view.resolve", ["project": project.project, "view": spec.object.mapValues(\.any)], as: PrintResolution.self)
            source = plate.model ?? plate.project
            guard let studio = targets.first(where: { $0.bundleID == "com.bambulab.bambu-studio" }) else {
                throw Reslicer.Problem.unavailable
            }
            let job = try SliceJob(plate, root: URL(fileURLWithPath: project.root))
            let output = try await Reslicer.slice(model: job.model, previous: job.file, studio: studio.url)
            defer { try? FileManager.default.removeItem(at: output.deletingLastPathComponent()) }
            do {
                try await job.save(output)
            } catch CocoaError.fileWriteNoPermission {
                // Previously bookmarked folders may grant read-only access.
                let panel = NSSavePanel()
                panel.directoryURL = job.file.deletingLastPathComponent()
                panel.nameFieldStringValue = job.file.lastPathComponent
                panel.message = "Save the new slice over \(job.file.lastPathComponent) to update this project."
                guard await panel.begin() == .OK, let url = panel.url else { return }
                guard url.standardizedFileURL == job.file.standardizedFileURL else {
                    throw EngineError(code: "destination", message: "Choose the existing plate so the project can use the new slice.")
                }
                try await job.save(output)
            }
            source = nil
            let _: RefreshResult = try await tab.engine.call("project.refresh", ["project": project.project, "paths": [job.file.path]])
            AccessibilityNotification.Announcement("Re-sliced \(job.model.lastPathComponent)").post()
        } catch let error as EngineError {
            issue = error.description
        } catch {
            issue = error.localizedDescription
        }
    }
}

@MainActor @Observable
private final class SliceJobs {
    static let shared = SliceJobs()
    var running = Set<String>()
}

struct SliceJob: Sendable {
    let model: URL
    let file: URL

    init(_ plate: PrintResolution, root: URL) throws {
        let folder = root.resolvingSymlinksInPath().path + "/"
        guard let model = plate.model, let name = plate.printFile,
              case .object(let stage) = plate.stage, case .object(let scene)? = stage["scene"],
              scene["file"]?.string == model.path, (scene["units"]?.string ?? "mm") == "mm",
              (scene["up"]?.string ?? "z") == "z", (plate.view.options["plate"]?.number ?? 1) == 1,
              model.pathExtension.lowercased() == "stl", name.lowercased().hasSuffix(".gcode.3mf"),
              model.path.hasPrefix(folder), name.hasPrefix(folder),
              model.resolvingSymlinksInPath().path == model.path,
              URL(fileURLWithPath: name).resolvingSymlinksInPath().path == name
        else { throw Reslicer.Problem.complex }
        self.model = model
        file = URL(fileURLWithPath: name)
    }

    @concurrent func save(_ output: URL) async throws {
        let folder = output.deletingLastPathComponent()
        let files = FileManager.default
        guard model.resolvingSymlinksInPath().path == model.path, file.resolvingSymlinksInPath().path == file.path,
              files.contentsEqual(atPath: model.path, andPath: folder.appending(component: model.lastPathComponent).path),
              files.contentsEqual(atPath: file.path, andPath: folder.appending(component: "previous.3mf").path)
        else { throw EngineError(code: "changed", message: "The model or plate changed while slicing. Try again with the latest files.") }
        try Data(contentsOf: output, options: .mappedIfSafe).write(to: file, options: .atomic)
    }
}
