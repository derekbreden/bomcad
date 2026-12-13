import Foundation
import Observation

/// Axis-aligned bounding box in millimetres (world frame, +Z up).
public struct BoundingBoxMm: Hashable, Sendable {
    public let min: [Double]
    public let max: [Double]

    public init(min: [Double], max: [Double]) {
        self.min = min
        self.max = max
    }

    public var size: [Double]? {
        guard min.count == 3, max.count == 3 else { return nil }
        return [abs(max[0] - min[0]), abs(max[1] - min[1]), abs(max[2] - min[2])]
    }
}

/// Screenshot-legible geometry properties for the active 3D selection.
public struct SelectionDetails: Hashable, Sendable {
    public let solid: String
    public let part: String?
    public let faceIndex: Int?
    public let mode: String?
    public let pointMm: [Double]
    public let label: String
    public let pick: String
    public let box: BoundingBoxMm?

    public init(
        solid: String,
        part: String? = nil,
        faceIndex: Int? = nil,
        mode: String? = nil,
        pointMm: [Double] = [],
        label: String,
        pick: String,
        box: BoundingBoxMm? = nil
    ) {
        self.solid = solid
        self.part = part
        self.faceIndex = faceIndex
        self.mode = mode
        self.pointMm = pointMm
        self.label = label
        self.pick = pick
        self.box = box
    }
}

/// One tab: a project, the view it shows, and where it has been.
///
/// Every area of the app is handed the tab it is shown in. An area reads `current`, asks the
/// `engine`, and calls `show` or `openTab` when the person follows something.
@MainActor
@Observable
public final class TabModel: Identifiable {
    public nonisolated let id = UUID()
    public let engine: Engine
    public private(set) var project: ProjectInfo
    /// What the tab shows now.
    public private(set) var current: ViewSpec
    /// The group selected while browsing this tab's parts catalog.
    public var catalogSection: String?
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

    public func updateProject(_ summary: ProjectInfo) {
        guard summary.project == project.project, summary.root == project.root else { return }
        project = summary
    }

    /// Shows a view in this tab and remembers where it came from, as it stood (its camera, its
    /// layer), so Back returns to it as it was left. Another mode of the same item is a step of
    /// its own.
    public func show(_ view: ViewSpec) {
        guard view != current else { return }
        if !view.showsSameThing(as: current) {
            behind.append(viewAsItStands)
            ahead.removeAll()
        }
        current = view
    }

    /// Records how the current view now stands (its camera, what is hidden) without adding a
    /// step to go back to.
    public func update(options: [String: JSONValue]) {
        current.options = options
    }

    public var pickedSolid: String? {
        guard current.view == "3d" else { return nil }
        return pick?.split(separator: "\n").first { $0.hasPrefix("solid: ") }.map { String($0.dropFirst(7)) }
    }

    /// Return to the last camera, layer or pair for this part unless a fresh pick takes priority.
    public func switchMode(to mode: String) {
        guard Self.stageViews.contains(mode), Self.stageViews.contains(current.view), mode != current.view, let name = current.name else { return }
        let recent = behind.reversed().prefix { $0.name == name && Self.stageViews.contains($0.view) }.first { $0.view == mode }
        let source = current.options
        let carried = mode == "fit" ? source["solid"] : (mode == "print" ? source["moving"] : nil)
        let key = mode == "fit" ? "moving" : "solid"
        if let solid = pickedSolid ?? carried?.string, recent?.options[key]?.string != solid {
            show(ViewSpec(view: mode, name: name, options: [key: .string(solid)]))
            return
        }
        show(recent ?? ViewSpec(view: mode, name: name))
    }

    public var canGoBack: Bool { !behind.isEmpty }
    public var canGoForward: Bool { !ahead.isEmpty }

    public func goBack() {
        guard let view = behind.popLast() else { return }
        ahead.append(viewAsItStands)
        current = view
    }

    public func goForward() {
        guard let view = ahead.popLast() else { return }
        behind.append(viewAsItStands)
        current = view
    }

    public func openTab(_ view: ViewSpec) { onOpenTab(view) }

    /// Copies a link to `view`, or to the current view as it stands.
    public func copyLink(_ view: ViewSpec? = nil) { onCopyLink(view ?? current) }

    // MARK: The stage

    /// The pick text of what is selected on the stage, kept for view links and 3D→Fit/Print carry-over.
    public var pick: String?

    /// Structured geometry properties of the active stage selection for the Properties Inspector.
    public var selection: SelectionDetails?

    /// Axis-aligned bounding box of the currently shown stage geometry, in millimetres.
    public var stageBox: BoundingBoxMm?

    /// The current view as the stage stands now (camera, section, layer), for Copy Link and
    /// relaunch. The stage sets it while it is shown and clears it when it goes away.
    @ObservationIgnored public var stageState: (@MainActor () -> ViewSpec?)?

    /// The stage drawn as PNG bytes at a size in pixels, for Copy Picture and Save Picture.
    /// The stage sets it while it is shown and clears it when it goes away.
    @ObservationIgnored public var stagePicture: (@MainActor (_ widthPx: Int, _ heightPx: Int) async -> Data?)?

    /// The view to write into a link: the stage's state where there is one and it stands on
    /// what the tab shows, else `current`.
    public var viewAsItStands: ViewSpec {
        guard Self.stageViews.contains(current.view), let stood = stageState?(), stood.showsSameThing(as: current) else { return current }
        return stood
    }

    /// The views a stage draws, whose camera and options the stage keeps.
    public static let stageViews: Set<String> = ["3d", "print", "fit"]

    // MARK: Relaunch

    /// Where the tab has been and can go forward to: what relaunch saves.
    public struct History: Codable, Hashable, Sendable {
        /// Views to go back to, the most recent last.
        public var back: [ViewSpec]
        /// Views to go forward to, the next last.
        public var forward: [ViewSpec]

        public init(back: [ViewSpec] = [], forward: [ViewSpec] = []) {
            self.back = back
            self.forward = forward
        }
    }

    public var history: History { History(back: behind, forward: ahead) }

    /// Puts back the history saved from an earlier launch.
    public func restore(_ history: History) {
        behind = history.back
        ahead = history.forward
    }
}
