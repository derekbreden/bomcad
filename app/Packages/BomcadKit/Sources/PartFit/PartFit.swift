import Engine
import SwiftUI

/// Two parts where they meet: clearances, sections, seated and apart.
public struct PartFitView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        ContentUnavailableView("Fit", systemImage: "arrow.left.and.right")
    }
}
