import Design
import Details
import SwiftUI

DemoHost.run(title: "Details", size: CGSize(width: 720, height: 900)) { tab in
    NavigationStack {
        StageBackdrop()
            .ignoresSafeArea()
            .inspector(isPresented: .constant(true)) {
                DetailsView(tab: tab)
                    .inspectorColumnWidth(min: 240, ideal: 290, max: 400)
            }
    }
}
