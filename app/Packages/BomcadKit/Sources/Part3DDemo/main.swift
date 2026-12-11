// Part3DDemo: the 3D view of one part or model file, on a project folder.
//
//   swift run Part3DDemo --project <folder> --link "3d/<name>" [--appearance light|dark]
//       [--snapshot out.png] [--wait seconds] [--exercise <folder>]

import Design
import Foundation
import Part3D
import SwiftUI

if let index = CommandLine.arguments.firstIndex(of: "--exercise"), index + 1 < CommandLine.arguments.count {
    let folder = URL(fileURLWithPath: CommandLine.arguments[index + 1])
    try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    Task { @MainActor in await Exercise.run(into: folder) }
}

DemoHost.run(title: "3D", size: CGSize(width: 1200, height: 800)) { tab in
    Exercise.tab = tab
    return Part3DView(tab: tab)
}
