// PartPrintDemo: the Print view of one part or sliced file, on a project folder.
//
//   swift run PartPrintDemo --project <folder> --link "print/<name>" [--appearance light|dark]
//       [--snapshot out.png] [--wait seconds]
//       [--exercise <folder> [--plates <part>] [--stale <part>] [--unsliced <part>]]

import Design
import Foundation
import PartPrint
import SwiftUI

if let index = CommandLine.arguments.firstIndex(of: "--exercise"), index + 1 < CommandLine.arguments.count {
    let folder = URL(fileURLWithPath: CommandLine.arguments[index + 1])
    try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    Task { @MainActor in await Exercise.run(into: folder) }
}

DemoHost.run(title: "Print", size: CGSize(width: 1280, height: 820)) { tab in
    Exercise.tab = tab
    return PartPrintView(tab: tab)
}
