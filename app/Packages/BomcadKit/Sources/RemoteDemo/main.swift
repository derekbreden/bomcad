import AppKit
import Design
import Engine
import Foundation
import Remote
import SwiftUI

// Remote Access demo and snapshot harness.
// Besides DemoHost's arguments (--project, --appearance, --snapshot, --wait, --size):
//   --pane settings|pairing|popover|sidebar   which view to show; default settings
//   --state off|ready|pairing|paired|connected|error   preview preset; default connected (or pairing for --pane pairing)
//   --live                                    use the real Engine instead of preview fixtures (requires --project)

func option(_ name: String) -> String? {
    let arguments = CommandLine.arguments
    guard let index = arguments.firstIndex(of: name), index + 1 < arguments.count else { return nil }
    return arguments[index + 1]
}

let pane = option("--pane") ?? "settings"
let defaultState = pane == "pairing" ? "pairing" : "connected"
let stateName = option("--state") ?? defaultState
let preset = RemoteModel.PreviewPreset(rawValue: stateName) ?? .connected
let live = CommandLine.arguments.contains("--live")

let size: CGSize = switch pane {
case "pairing": CGSize(width: 440, height: 590)
case "popover": CGSize(width: 340, height: 390)
case "sidebar": CGSize(width: 280, height: 180)
default: CGSize(width: 520, height: 740)
}

struct RemoteDemoView: View {
    let model: RemoteModel
    @State private var showingPairing = false

    var body: some View {
        Group {
            switch pane {
            case "pairing":
                PairingSheet(model: model)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            case "popover":
                RemotePopover(
                    model: model,
                    onPair: {
                        model.endPairingSession()
                        showingPairing = true
                    },
                    openSettings: { print("Open Settings › Remote") }
                )
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .sheet(isPresented: $showingPairing, onDismiss: { model.endPairingSession() }) {
                    PairingSheet(model: model)
                }
            case "sidebar":
                VStack(alignment: .leading) {
                    Spacer()
                    Divider().padding(.horizontal, 16)
                    RemoteStatusButton(model: model) { print("Open Settings › Remote") }
                        .padding(.horizontal, 18)
                        .padding(.vertical, 12)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            default:
                RemoteSettingsView(model: model)
            }
        }
        .frame(minWidth: size.width, minHeight: size.height)
    }
}

@MainActor
func runStandalonePreview() -> Never {
    let app = NSApplication.shared
    app.setActivationPolicy(.regular)
    switch option("--appearance") {
    case "dark": app.appearance = NSAppearance(named: .darkAqua)
    case "light": app.appearance = NSAppearance(named: .aqua)
    default: break
    }
    let chosenSize: CGSize = {
        guard let raw = option("--size") else { return size }
        let parts = raw.split(separator: "x").compactMap { Double($0) }
        return parts.count == 2 ? CGSize(width: parts[0], height: parts[1]) : size
    }()
    let snapshotPath = option("--snapshot").map {
        URL(fileURLWithPath: ($0 as NSString).expandingTildeInPath).standardizedFileURL.path
    }
    let waitSeconds = option("--wait").flatMap(Double.init) ?? 1.2

    final class Delegate: NSObject, NSApplicationDelegate {
        func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
    }
    let delegate = Delegate()
    app.delegate = delegate

    let model = RemoteModel.preview(preset)
    let window = NSWindow(
        contentRect: NSRect(origin: .zero, size: chosenSize),
        styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
        backing: .buffered,
        defer: false
    )
    window.title = "Remote (\(pane) · \(preset.rawValue))"
    window.isReleasedWhenClosed = false
    window.contentView = NSHostingView(rootView: RemoteDemoView(model: model))
    window.center()
    window.level = .floating
    window.makeKeyAndOrderFront(nil)
    app.activate()

    if let snapshotPath {
        DispatchQueue.main.asyncAfter(deadline: .now() + waitSeconds) {
            try? FileManager.default.removeItem(atPath: snapshotPath)
            let capture = Process()
            capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            capture.arguments = ["-x", "-o", "-l\(window.windowNumber)", snapshotPath]
            if (try? capture.run()) != nil { capture.waitUntilExit() }
            if capture.terminationStatus != 0 || !FileManager.default.fileExists(atPath: snapshotPath) {
                if let view = window.contentView,
                   let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds)
                {
                    view.cacheDisplay(in: view.bounds, to: rep)
                    if let png = rep.representation(using: .png, properties: [:]) {
                        try? png.write(to: URL(fileURLWithPath: snapshotPath))
                    }
                }
            }
            print(snapshotPath)
            exit(0)
        }
    }

    app.run()
    exit(0)
}

if option("--project") != nil || live {
    DemoHost.run(title: "Remote", size: size) { tab in
        let model = live
            ? RemoteModel.shared(for: tab.engine, storage: .memory())
            : RemoteModel.preview(preset)
        RemoteDemoView(model: model)
    }
} else {
    runStandalonePreview()
}
