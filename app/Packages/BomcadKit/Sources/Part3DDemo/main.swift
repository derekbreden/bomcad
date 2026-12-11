// Part3DDemo: the 3D view of one part or model file, on a project folder.
//
//   swift run Part3DDemo --project <folder> --link "3d/<name>" [--appearance light|dark]
//       [--snapshot out.png] [--wait seconds] [--exercise <folder>] [--exercise-compare <folder>]
//       [--walk-panes [--print <name>]]

import Design
import Foundation
import Part3D
import SwiftUI

if let index = CommandLine.arguments.firstIndex(of: "--exercise"), index + 1 < CommandLine.arguments.count {
    let folder = URL(fileURLWithPath: CommandLine.arguments[index + 1])
    try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    Task { @MainActor in await Exercise.run(into: folder) }
}

if let index = CommandLine.arguments.firstIndex(of: "--read-accessibility"), let pid = Int32(CommandLine.arguments[index + 1]) {
    print(AccessibilityWalk.read(pid: pid))
    exit(0)
}

if let index = CommandLine.arguments.firstIndex(of: "--exercise-compare"), index + 1 < CommandLine.arguments.count {
    let folder = URL(fileURLWithPath: CommandLine.arguments[index + 1])
    try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    Task { @MainActor in await CompareExercise.run(into: folder) }
}

if CommandLine.arguments.contains("--walk-panes") {
    Task { @MainActor in await PaneWalk.run() }
}

DemoHost.run(title: "3D", size: CGSize(width: 1200, height: 800)) { tab in
    Exercise.tab = tab
    CompareExercise.tab = tab
    PaneWalk.tab = tab
    return Part3DView(tab: tab)
}
