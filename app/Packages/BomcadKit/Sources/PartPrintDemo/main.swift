// PartPrintDemo: the Print view of one part or sliced file, on a project folder.
//
//   swift run PartPrintDemo --project <folder> --link "print/<name>" [--appearance light|dark]
//       [--snapshot out.png] [--wait seconds]

import Design
import PartPrint
import SwiftUI

DemoHost.run(title: "Print", size: CGSize(width: 1280, height: 820)) { tab in
    PartPrintView(tab: tab)
}
