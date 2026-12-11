import Engine
import SwiftUI

/// A part or assembly on the stage, with the tools for looking at it.
public struct Part3DView: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        ContentUnavailableView("3D", systemImage: "cube")
    }
}
