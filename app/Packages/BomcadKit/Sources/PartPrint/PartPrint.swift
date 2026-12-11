import Engine
import SwiftUI

/// A sliced print played layer by layer, with the Print button.
public struct PartPrintView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        ContentUnavailableView("Print", systemImage: "printer")
    }
}
