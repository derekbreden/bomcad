import AppKit
import Engine
import SwiftUI

/// Opens one window on an area, for its demo executable.
///
/// Arguments:
/// - `--project <folder>`: opens the folder through the engine and hands the area a tab on it.
/// - `--link <link body>`: the view the tab starts on, such as `3d/bracket`; default `parts`.
/// - `--appearance light|dark`
/// - `--replies <folder>`: answers each op that has a file `<op>.json` there from the file.
/// - `--snapshot <out.png>`: writes a PNG of the window's content once it has settled, and quits.
/// - `--wait <seconds>`: how long to let it settle before the snapshot; default 2.
@MainActor
public enum DemoHost {
    public static func run<Content: View>(
        title: String,
        size: CGSize,
        @ViewBuilder content: @escaping @MainActor (TabModel) -> Content
    ) -> Never {
        let options = Options(CommandLine.arguments)
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        switch options.appearance {
        case "dark": app.appearance = NSAppearance(named: .darkAqua)
        case "light": app.appearance = NSAppearance(named: .aqua)
        default: break
        }
        app.mainMenu = mainMenu(title: title)
        delegate = Delegate()
        app.delegate = delegate

        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false)
        window.title = title
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(
            rootView: DemoRoot(options: options, content: content) {
                guard let output = options.snapshot else { return }
                snapshot(window, to: output)
                exit(0)
            })
        window.center()
        window.makeKeyAndOrderFront(nil)
        app.activate()
        app.run()
        exit(0)
    }

    private static var delegate: Delegate?

    /// Writes the window as the window server shows it, glass included; where the system does
    /// not allow that, the view drawn by itself, without materials.
    private static func snapshot(_ window: NSWindow, to output: String) {
        try? FileManager.default.removeItem(atPath: output)
        let capture = Process()
        capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        capture.arguments = ["-x", "-o", "-l\(window.windowNumber)", output]
        if (try? capture.run()) != nil {
            capture.waitUntilExit()
        }
        if capture.terminationStatus != 0 || !FileManager.default.fileExists(atPath: output) {
            guard let view = window.contentView, let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else {
                FileHandle.standardError.write(Data("The window could not be drawn.\n".utf8))
                exit(1)
            }
            view.cacheDisplay(in: view.bounds, to: rep)
            guard let png = rep.representation(using: .png, properties: [:]),
                (try? png.write(to: URL(fileURLWithPath: output))) != nil
            else {
                FileHandle.standardError.write(Data("The picture could not be written to \(output).\n".utf8))
                exit(1)
            }
        }
        print(output)
    }

    private static func mainMenu(title: String) -> NSMenu {
        let menu = NSMenu()
        let appItem = NSMenuItem()
        appItem.submenu = NSMenu()
        appItem.submenu?.addItem(withTitle: "Quit \(title)", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let editItem = NSMenuItem()
        editItem.submenu = NSMenu(title: "Edit")
        editItem.submenu?.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        editItem.submenu?.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        editItem.submenu?.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        editItem.submenu?.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        menu.addItem(appItem)
        menu.addItem(editItem)
        return menu
    }

    struct Options {
        var project: String?
        var link: String?
        var appearance: String?
        var replies: String?
        var snapshot: String?
        var wait: Double = 2

        init(_ arguments: [String]) {
            var rest = arguments.dropFirst()
            while let key = rest.popFirst() {
                let value = rest.popFirst()
                switch key {
                case "--project": project = value.map(Self.absolute)
                case "--link": link = value
                case "--appearance": appearance = value
                case "--replies": replies = value.map(Self.absolute)
                case "--snapshot": snapshot = value.map(Self.absolute)
                case "--wait": wait = value.flatMap(Double.init) ?? wait
                default: rest.insert(contentsOf: value.map { [$0] } ?? [], at: rest.startIndex)
                }
            }
        }

        static func absolute(_ path: String) -> String {
            URL(fileURLWithPath: (path as NSString).expandingTildeInPath).standardizedFileURL.path
        }
    }

    private final class Delegate: NSObject, NSApplicationDelegate {
        func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
    }
}

private struct DemoRoot<Content: View>: View {
    let options: DemoHost.Options
    let content: @MainActor (TabModel) -> Content
    let settled: @MainActor () -> Void
    @State private var tab: Loadable<TabModel> = .loading
    @State private var requests: Requests?

    var body: some View {
        Group {
            switch tab {
            case .loading:
                ProgressView("Opening the project")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            case .failed(let error):
                FailureState("Couldn't open the project", error: error)
            case .loaded(let tab):
                content(tab)
            }
        }
        .environment(\.requests, requests)
        .task {
            tab = await open()
            try? await Task.sleep(for: .seconds(options.wait))
            settled()
        }
    }

    private func open() async -> Loadable<TabModel> {
        guard let root = options.project else {
            return .failed(EngineError(code: "bad_request", message: "No project folder was given.", hint: "Run with --project <folder>."))
        }
        let engine: Engine
        do {
            engine = try Engine(cacheDirectory: URL.cachesDirectory.appending(path: "bomcad-demo"))
        } catch {
            return .failed(EngineError(error))
        }
        let requests = options.replies.map { Requests.recorded(in: URL(fileURLWithPath: $0), otherwise: engine) } ?? .engine(engine)
        self.requests = options.replies == nil ? nil : requests
        do {
            let project: ProjectInfo = try await requests.call("project.open", ["root": .string(root)])
            var view = ViewSpec(view: "parts")
            if let link = options.link {
                let full = link.hasPrefix("bomcad:") || link.hasPrefix("http") ? link : "bomcad:" + link
                view = try await requests.call("link.parse", ["link": .string(full)], as: ParsedLink.self).view
            }
            let tab = TabModel(engine: engine, project: project, view: view)
            tab.onOpenTab = { view in print("Open in a new tab:", view.object) }
            tab.onCopyLink = { view in
                Task {
                    do {
                        let link = try await requests.call("link.format", ["view": .object(view.object)], as: FormattedLink.self).link
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(link, forType: .string)
                        print("Copied", link)
                    } catch {
                        print("Couldn't copy a link:", EngineError(error))
                    }
                }
            }
            return .loaded(tab)
        } catch {
            return .failed(EngineError(error))
        }
    }
}

private struct ParsedLink: Decodable, Sendable {
    let view: ViewSpec
}

private struct FormattedLink: Decodable, Sendable {
    let link: String
}
