import Engine

/// A place in the sidebar: one kind of thing the project has.
enum Place: String, CaseIterable, Identifiable, Sendable {
    case parts
    case checks
    case changes
    case guides
    case cost
    case build

    var id: String { rawValue }

    var title: String {
        switch self {
        case .parts: "Parts"
        case .checks: "Checks"
        case .changes: "Changes"
        case .guides: "Guides"
        case .cost: "Cost"
        case .build: "Build"
        }
    }

    var systemImage: String {
        switch self {
        case .parts: "square.grid.2x2"
        case .checks: "checkmark.circle"
        case .changes: "arrow.left.arrow.right"
        case .guides: "book.closed"
        case .cost: "dollarsign.circle"
        case .build: "hammer"
        }
    }

    /// The views (`ViewSpec.view`) of the things this place lists.
    var views: Set<String> {
        switch self {
        case .parts: ["3d", "print", "fit", "parts"]
        case .checks: ["check"]
        case .changes: ["change"]
        case .guides: ["guide"]
        case .cost: ["cost"]
        case .build: ["build"]
        }
    }

    /// The places a project shows, in the project's order. Places this app does not know are
    /// left out.
    static func shown(for project: ProjectInfo) -> [Place] {
        var seen = Set<Place>()
        return project.places.compactMap(Place.init(rawValue:)).filter { seen.insert($0).inserted }
    }

    /// The place whose list holds what `view` shows, among `places`.
    static func holding(_ view: ViewSpec, among places: [Place]) -> Place? {
        places.first { $0.views.contains(view.view) }
    }
}
