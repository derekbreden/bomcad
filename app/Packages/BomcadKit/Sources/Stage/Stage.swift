import Engine
import SwiftUI

/// One stage: what it shows, and what the person has done to it.
@MainActor
@Observable
public final class StageModel {
    public let engine: Engine
    public private(set) var isLoading = false
    public private(set) var failure: EngineError?

    public init(engine: Engine) {
        self.engine = engine
    }

    /// Shows a view of an open project.
    public func show(project: String, view: ViewSpec, keepCamera: Bool = false) {}

    /// Shows one file by itself.
    public func show(file: URL) {}
}

/// A stage drawn by the engine.
public struct StageView: View {
    private let model: StageModel

    public init(model: StageModel) {
        self.model = model
    }

    public var body: some View {
        Color.clear
    }
}
