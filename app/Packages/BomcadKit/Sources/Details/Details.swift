import Engine
import SwiftUI

/// The inspector: what is known about the thing the tab shows and the thing selected.
public struct DetailsView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        ContentUnavailableView("Details", systemImage: "info.circle")
    }
}
