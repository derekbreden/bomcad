import AppKit
import Foundation

/// An app on this Mac that can take a sliced file: one that sends it to a printer, or a slicer.
struct PrintTarget: Hashable, Sendable, Identifiable {
    enum Kind: Sendable {
        /// Sends a sliced file to a printer in the shop.
        case sender
        /// Opens a file to slice it, or to look at and send a slice.
        case slicer
    }

    let bundleID: String
    let name: String
    let kind: Kind
    /// Where the app is installed.
    let url: URL

    var id: String { bundleID }
}

/// Finds what on this Mac can take a sliced file, and hands the file over.
enum PrintTargets {
    /// The apps looked for, printer senders first, each by its bundle identifier.
    static let known: [(bundleID: String, name: String, kind: PrintTarget.Kind)] = [
        ("com.bambulab.bambu-connect", "Bambu Connect", .sender),
        ("com.bambulab.bambu-studio", "Bambu Studio", .slicer),
        ("com.softfever3d.orca-slicer", "OrcaSlicer", .slicer),
        ("com.prusa3d.slic3r", "PrusaSlicer", .slicer),
        ("nl.ultimaker.cura", "UltiMaker Cura", .slicer),
    ]

    /// The `UserDefaults` key of the app the person chose for Print.
    static let choiceKey = "printTarget"

    /// The known apps that are installed, in the order `known` lists them; `locate` finds an
    /// app's URL from its bundle identifier.
    static func installed(locate: (String) -> URL? = { NSWorkspace.shared.urlForApplication(withBundleIdentifier: $0) }) -> [PrintTarget] {
        known.compactMap { app in
            locate(app.bundleID).map { PrintTarget(bundleID: app.bundleID, name: app.name, kind: app.kind, url: $0) }
        }
    }

    /// What Print does first: the person's choice while it is installed, else the first app that
    /// sends to a printer, else the first slicer; `nil` when none is installed.
    static func main(of installed: [PrintTarget], chosen: String?) -> PrintTarget? {
        installed.first { $0.bundleID == chosen }
            ?? installed.first { $0.kind == .sender }
            ?? installed.first
    }

    /// The other installed apps, for Print's menu.
    static func others(of installed: [PrintTarget], chosen: String?) -> [PrintTarget] {
        let first = main(of: installed, chosen: chosen)
        return installed.filter { $0 != first }
    }

    /// The installed slicers, for a model that has not been sliced.
    static func slicers(of installed: [PrintTarget]) -> [PrintTarget] {
        installed.filter { $0.kind == .slicer }
    }

    /// Opens `file` in `target` with the system's open-with.
    @MainActor
    static func open(_ file: URL, in target: PrintTarget) async throws {
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        _ = try await NSWorkspace.shared.open([file], withApplicationAt: target.url, configuration: configuration)
    }

    /// Shows `file` selected in a Finder window.
    @MainActor
    static func reveal(_ file: URL) {
        NSWorkspace.shared.activateFileViewerSelecting([file])
    }
}
