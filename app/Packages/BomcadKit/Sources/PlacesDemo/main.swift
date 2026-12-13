// PlacesDemo: one window on a page of a project: checks, changes, guides, the catalog, or
// Materials with its inspector beside it.
//
//   swift run PlacesDemo --project <folder> --link "<view>[/<name>]" [--appearance light|dark] [--snapshot out.png]
//
// `--stock` opens Materials on its Stock tab.

import Design
import Engine
import Places
import SwiftUI

let materials = MaterialsWorkspace(stock: CommandLine.arguments.contains("--stock"))

DemoHost.run(title: "Places", size: CGSize(width: 1100, height: 760)) { tab in
    if ["build", "cost"].contains(tab.current.view) {
        HStack(spacing: 0) {
            PlaceView(tab: tab)
            Divider()
            MaterialsInspector(tab: tab, workspace: materials).frame(width: 300)
        }
        .environment(materials)
    } else {
        PlaceView(tab: tab)
    }
}
