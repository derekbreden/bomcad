import Engine

/// A place in the sidebar: one kind of thing the project has.
enum Place: String, CaseIterable, Identifiable, Sendable {
    case parts
    case checks
    case changes
    case guides
    case cost
    case build
    case books
    case erp

    var id: String { rawValue }

    var title: String {
        switch self {
        case .parts: "Parts"
        case .checks: "Checks"
        case .changes: "Changes"
        case .guides: "Guides"
        case .cost: "Cost"
        case .build: "Materials"
        case .books: "Books"
        case .erp: "Enterprise ERP"
        }
    }

    var overview: ViewSpec {
        switch self {
        case .checks: ViewSpec(view: "check")
        case .changes: ViewSpec(view: "change")
        case .guides: ViewSpec(view: "guide")
        default: ViewSpec(view: rawValue)
        }
    }

    var systemImage: String {
        switch self {
        case .parts: "cube"
        case .checks: "checkmark.circle"
        case .changes: "clock.arrow.circlepath"
        case .guides: "book.closed"
        case .cost: "dollarsign.circle"
        case .build: "list.bullet.rectangle"
        case .books: "books.vertical"
        case .erp: "building.2"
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
        case .build: ["build", "cost"]
        case .books: ["books"]
        case .erp: ["erp"]
        }
    }

    /// The places a project shows, in the project's order. Places this app does not know are
    /// left out.
    static func shown(for project: ProjectInfo) -> [Place] {
        var seen = Set<Place>()
        return project.places.compactMap(Place.init(rawValue:)).filter { seen.insert($0).inserted }
    }

    /// Overviews already show their full index in the main pane. Keep parts at hand
    /// until the user drills into a check, change or guide.
    static func browser(for view: ViewSpec, among places: [Place]) -> Place? {
        if view.name == nil || ["build", "cost", "books", "erp"].contains(view.view), places.contains(.parts) { return .parts }
        return holding(view, among: places)
    }

    /// The place whose list holds what `view` shows, among `places`.
    static func holding(_ view: ViewSpec, among places: [Place]) -> Place? {
        places.first { $0.views.contains(view.view) }
    }
}
