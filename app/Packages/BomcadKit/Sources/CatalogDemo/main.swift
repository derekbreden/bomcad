import Catalog
import Design
import SwiftUI

// Also takes `-PartsLayout list` to show the parts as a list.
DemoHost.run(title: "Catalog", size: CGSize(width: 820, height: 660)) { tab in
    NavigationSplitView {
        SidebarView(tab: tab)
            .navigationSplitViewColumnWidth(min: 200, ideal: 260, max: 420)
    } detail: {
        StageBackdrop()
            .ignoresSafeArea()
    }
}
