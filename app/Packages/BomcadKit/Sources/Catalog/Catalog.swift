import Engine
import SwiftUI

/// The sidebar: the places row, search, and the list of the place chosen.
public struct SidebarView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        ContentUnavailableView("Parts", systemImage: "square.grid.2x2")
    }
}
