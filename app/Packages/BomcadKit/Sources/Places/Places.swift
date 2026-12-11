import Engine
import SwiftUI

/// The pages for a tab whose view is a check, a change, a guide, cost, build or the catalog.
public struct PlaceView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        ContentUnavailableView("Nothing here yet", systemImage: "tray")
    }
}
