import Engine
import SwiftUI

/// Settings › Agents: the switch, the line to paste into each agent app, and what agents asked.
public struct AgentsSettingsView: View {
    private let engine: Engine

    public init(engine: Engine) {
        self.engine = engine
    }

    public var body: some View {
        ContentUnavailableView("Agents", systemImage: "point.3.connected.trianglepath.dotted")
    }
}

/// The sidebar footer's one quiet row: whether agents can connect. Opens the connection popover.
public struct AgentsStatusButton: View {
    private let engine: Engine

    public init(engine: Engine) {
        self.engine = engine
    }

    public var body: some View {
        Label("Agents off", systemImage: "circle")
            .labelStyle(.titleAndIcon)
            .foregroundStyle(.secondary)
    }
}
