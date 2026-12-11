// PartFitDemo: the Fit view of one fit, or of two solids, on a project folder.
//
//   swift run PartFitDemo --project <folder> --link "fit/<id>" [--appearance light|dark]
//       [--snapshot out.png] [--wait seconds]
//       [--pose apart] [--map 0] [--section 1|2] [--exercise <folder>]
//
// `--section 1` cuts through the tightest point along the fit's first section plane, `2` along
// the second, as a link that names that plane would.

import Design
import Engine
import Foundation
import PartFit
import SwiftUI

/// The value after `key` on the command line.
func argument(_ key: String) -> String? {
    guard let i = CommandLine.arguments.firstIndex(of: key), i + 1 < CommandLine.arguments.count else { return nil }
    return CommandLine.arguments[i + 1]
}

/// The fit's section plane `index` (from 1) as a View holds it, from `fit.measure`.
func plane(_ tab: TabModel, fit: String, index: Int) async -> JSONValue? {
    struct Measured: Decodable {
        struct Report: Decodable {
            struct Section: Decodable {
                let point: [Double]
                let normal: [Double]
            }
            let sections: [Section]
        }
        let report: Report
    }
    guard let measured: Measured = try? await tab.engine.call("fit.measure", ["project": tab.project.project, "fit": fit]),
        index >= 1, index <= measured.report.sections.count
    else { return nil }
    let s = measured.report.sections[index - 1]
    return .object(["at": .array(s.point.map { .number($0) }), "normal": .array(s.normal.map { .number($0) })])
}

if let folder = argument("--exercise").map(URL.init(fileURLWithPath:)) {
    try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    Task { @MainActor in await Exercise.run(into: folder) }
}

DemoHost.run(title: "Fit", size: CGSize(width: 1200, height: 800)) { tab in
    Exercise.tab = tab
    var view = tab.current
    if let pose = argument("--pose") { view.options["pose"] = .string(pose) }
    if let map = argument("--map") { view.options["map"] = .bool(map != "0") }
    if view != tab.current { tab.show(view) }
    if let index = argument("--section").flatMap(Int.init), let name = tab.current.name {
        Task {
            guard let section = await plane(tab, fit: name, index: index) else { return }
            var cut = tab.current
            cut.options["section"] = section
            tab.show(cut)
        }
    }
    return PartFitView(tab: tab)
}
