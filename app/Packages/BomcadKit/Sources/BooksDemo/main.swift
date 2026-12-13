import AppKit
import Books
import Design
import Engine
import SwiftUI

/// Standalone preview runner for the native Mac Books host (`swift run BooksDemo`).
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
        if let sectionArg, let sec = BooksSection(rawValue: sectionArg) { model.section = sec }
        if let densityArg, let den = BooksDensity(rawValue: densityArg) { model.density = den }
        if let appearanceArg, let appChoice = BooksAppearance(rawValue: appearanceArg) { model.appearance = appChoice }
        if let vaultArg { model.vaultPath = vaultArg }

        let host = NSHostingController(rootView: BooksWorkspaceView(tab: tab, model: model))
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
        window.makeKeyAndOrderFront(nil)
        app.activate(ignoringOtherApps: true)
        app.run()
    }
}
