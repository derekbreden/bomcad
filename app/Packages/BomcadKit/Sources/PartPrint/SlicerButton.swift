import AppKit
import Design
import Engine
import SwiftUI

/// A model can be opened for slicing. A recording is never handed to a printer or slicer.
struct SlicerButton: View {
    let resolution: PrintResolution
    @AppStorage(PrintTargets.choiceKey) private var chosen = ""
    @State private var installed: [PrintTarget] = []
    @State private var failure: String?

    var body: some View {
        Group {
            if let source = resolution.model ?? resolution.project {
                if let target = PrintTargets.main(of: installed, chosen: chosen) {
                    PrintActions(title: "Slice", hint: "Prepare \(source.lastPathComponent) in \(target.name)", action: { open(source, in: target) }) {
                        Section(source.lastPathComponent) {
                            ForEach(installed) { app in
                                Button("Open in \(app.name)") { open(source, in: app) }
                            }
                            Button("Reveal in Finder") { PrintTargets.reveal(source) }
                        }
                        if let project = resolution.project, project != source {
                            Section("Slicer project · \(project.lastPathComponent)") {
                                ForEach(installed) { app in
                                    Button("Open Project in \(app.name)") { open(project, in: app) }
                                }
                                Button("Reveal Project in Finder") { PrintTargets.reveal(project) }
                            }
                        }
                    }
                } else {
                    Button("Show Model in Finder") { PrintTargets.reveal(source) }
                }
            }
        }
        .fixedSize()
        .task { installed = PrintTargets.slicers(of: PrintTargets.installed()) }
        .alert(failure ?? "", isPresented: Binding(get: { failure != nil }, set: { if !$0 { failure = nil } })) {
            Button("OK") { failure = nil }
        }
    }

    private func open(_ file: URL, in target: PrintTarget) {
        Task {
            do {
                try await PrintTargets.open(file, in: target)
            } catch {
                failure = "Couldn’t open \(file.lastPathComponent) in \(target.name)."
            }
        }
    }
}

struct PrintActions<Options: View>: View {
    var title = "Print"
    let hint: String
    let action: () -> Void
    @ViewBuilder let options: () -> Options

    var body: some View {
        HStack(spacing: 3) {
            Button("\(title)…", systemImage: "printer", action: action)
                .buttonStyle(.borderedProminent).tint(Palette.enamel)
                .help(hint).accessibilityLabel(title).accessibilityHint(hint)
            Menu(content: options) {
                Image(systemName: "chevron.down").font(.caption.weight(.semibold)).frame(width: 23, height: 26)
            }
            .menuStyle(.button).buttonStyle(.borderless).menuIndicator(.hidden)
            .accessibilityLabel("\(title) options").help("Choose an app or reveal the file")
        }
    }
}
