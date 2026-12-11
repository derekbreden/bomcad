import Foundation
import Observation

/// One tab: a project, the view it shows, and where it has been.
///
/// Every area of the app is handed the tab it is shown in. An area reads `current`, asks the
/// `engine`, and calls `show` or `openTab` when the person follows something.
@MainActor
@Observable
public final class TabModel: Identifiable {
    public nonisolated let id = UUID()
    public let engine: Engine
    public let project: ProjectInfo
    /// What the tab shows now.
    public private(set) var current: ViewSpec
    private var behind: [ViewSpec] = []
    private var ahead: [ViewSpec] = []

    /// Opens a view in a new tab. The window sets this.
    @ObservationIgnored public var onOpenTab: (ViewSpec) -> Void = { _ in }
    /// Puts a link to a view on the pasteboard. The window sets this.
    @ObservationIgnored public var onCopyLink: (ViewSpec) -> Void = { _ in }

    public init(engine: Engine, project: ProjectInfo, view: ViewSpec) {
        self.engine = engine
        self.project = project
        self.current = view
    }

    /// Shows a view in this tab and remembers where it came from.
    public func show(_ view: ViewSpec) {
        guard view != current else { return }
        if !view.showsSameThing(as: current) {
            behind.append(current)
            ahead.removeAll()
        }
        current = view
    }

    /// Records how the current view now stands (its camera, what is hidden) without adding a
    /// step to go back to.
    public func update(options: [String: JSONValue]) {
        current.options = options
    }

    public var canGoBack: Bool { !behind.isEmpty }
    public var canGoForward: Bool { !ahead.isEmpty }

    public func goBack() {
        guard let view = behind.popLast() else { return }
        ahead.append(current)
        current = view
    }

    public func goForward() {
        guard let view = ahead.popLast() else { return }
        behind.append(current)
        current = view
    }

    public func openTab(_ view: ViewSpec) { onOpenTab(view) }

    /// Copies a link to `view`, or to the current view as it stands.
    public func copyLink(_ view: ViewSpec? = nil) { onCopyLink(view ?? current) }
}
