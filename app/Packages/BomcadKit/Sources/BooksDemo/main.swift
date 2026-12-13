import AppKit
import Books
import Design
import Engine
import SwiftUI

/// Standalone preview/verification runner for the native Mac Books workspace (`swift run BooksDemo`).
/// Supports optional flags for visual inspection & screenshot verification:
///   `--vault <path>` `--section <review|moneyOut|moneyIn|builds|reconcile>`
///   `--density <comfortable|dense>` `--appearance <light|dark|system>`
///   `--basis <accrual|cash>` `--actor <name>`
///   `--as-of <YYYY-MM-DD>` `--screenshot <png_path>`
@main
struct BooksDemoApp {
    @MainActor
    static func main() {
        let args = CommandLine.arguments
        func arg(_ flag: String) -> String? {
            guard let idx = args.firstIndex(of: flag), args.indices.contains(idx + 1) else { return nil }
            return args[idx + 1]
        }

        let vaultArg = arg("--vault")
        let sectionArg = arg("--section")
        let densityArg = arg("--density")
        let appearanceArg = arg("--appearance")
        let basisArg = arg("--basis")
        let actorArg = arg("--actor")
        let asOfArg = arg("--as-of")
        let screenshotArg = arg("--screenshot")

        let app = NSApplication.shared
        app.setActivationPolicy(.regular)

        let cache = FileManager.default.temporaryDirectory.appending(path: "bomcad-books-demo-cache", directoryHint: .isDirectory)
        guard let engine = try? Engine(cacheDirectory: cache, appVersion: "books-demo") else {
            fputs("Failed to initialize Bomcad Engine.\n", stderr)
            exit(1)
        }

        let workspaceDir = FileManager.default.temporaryDirectory.appending(path: "bomcad-books-demo-workspace-\(UUID().uuidString)", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: workspaceDir, withIntermediateDirectories: true)

        let suite = "com.bomcad.booksdemo.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        let registry = BooksVaultRegistry(defaults: defaults)

        let info = ProjectInfo(
            project: "books-demo",
            id: "books-demo",
            name: "Bomcad Books Demo",
            root: workspaceDir.path(percentEncoded: false),
            places: ["parts", "build", "books"]
        )
        let tab = TabModel(engine: engine, project: info, view: ViewSpec(view: "books"))
        let model = BooksModel(projectRoot: info.root, requests: .engine(engine), registry: registry, defaults: defaults)
        if let asOfArg { model.asOfDate = asOfArg }
        if let actorArg { model.ownerActor = actorArg }
        if let basisArg, let b = BooksAccountingBasis(rawValue: basisArg) { model.basis = b }
        if let sectionArg, let sec = BooksSection(rawValue: sectionArg) { model.section = sec }
        if let densityArg, let den = BooksDensity(rawValue: densityArg) { model.density = den }
        if let appearanceArg, let appChoice = BooksAppearance(rawValue: appearanceArg) { model.appearance = appChoice }
        if let vaultArg { model.vaultPath = vaultArg }

        let rootView = BooksWorkspaceView(tab: tab, model: model)
        let host = NSHostingController(rootView: rootView)
        host.sizingOptions = []

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1280, height: 880),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = "Bomcad Books"
        window.contentViewController = host
        window.setContentSize(NSSize(width: 1280, height: 880))
        window.center()
        if let appearanceArg {
            if appearanceArg == "dark" {
                window.appearance = NSAppearance(named: .darkAqua)
            } else if appearanceArg == "light" {
                window.appearance = NSAppearance(named: .aqua)
            }
        }
        window.makeKeyAndOrderFront(nil)
        app.activate(ignoringOtherApps: true)

        if let screenshotArg {
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(2.2))
                window.contentView?.layoutSubtreeIfNeeded()
                try? await Task.sleep(for: .milliseconds(400))
                if let contentView = window.contentView,
                   let rep = contentView.bitmapImageRepForCachingDisplay(in: contentView.bounds) {
                    contentView.cacheDisplay(in: contentView.bounds, to: rep)
                    if let png = rep.representation(using: .png, properties: [:]) {
                        try? png.write(to: URL(fileURLWithPath: screenshotArg), options: .atomic)
                    }
                }
                defaults.removePersistentDomain(forName: suite)
                try? FileManager.default.removeItem(at: workspaceDir)
                app.terminate(nil)
            }
        }

        app.run()
    }
}
