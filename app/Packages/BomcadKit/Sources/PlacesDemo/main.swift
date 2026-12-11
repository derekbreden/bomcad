// PlacesDemo: one window on a page of a project: checks, changes, guides or the catalog.
//
//   swift run PlacesDemo --project <folder> --link "<view>[/<name>]" [--appearance light|dark] [--snapshot out.png]

import Design
import Places
import SwiftUI

DemoHost.run(title: "Places", size: CGSize(width: 1100, height: 760)) { tab in
    PlaceView(tab: tab)
}
