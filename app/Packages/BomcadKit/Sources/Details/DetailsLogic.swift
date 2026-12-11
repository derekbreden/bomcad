import Engine

/// The views whose `name` is a part with details.
let viewsWithDetails: Set<String> = ["3d", "print"]

/// The part the inspector describes for `view`, if any.
func partName(for view: ViewSpec) -> String? {
    viewsWithDetails.contains(view.view) ? view.name : nil
}

/// A section as the inspector shows it.
struct DetailSection: Hashable, Identifiable {
    let title: String
    let rows: [DetailRow]
    var id: String { title }
}

/// One line of details: a value, links to follow, or text to copy.
enum DetailRow: Hashable {
    case value(label: String, String)
    case links(label: String, [PartDetails.Link])
    case copy(label: String, String)

    /// The row, or nil when it has nothing in it.
    init?(_ row: PartDetails.Row) {
        if let links = row.links, !links.isEmpty {
            self = .links(label: row.label, links)
        } else if let copy = row.copy, !copy.isEmpty {
            self = .copy(label: row.label, copy)
        } else if let value = row.value, !value.isEmpty {
            self = .value(label: row.label, value)
        } else {
            return nil
        }
    }

    var label: String {
        switch self {
        case .value(let label, _), .links(let label, _), .copy(let label, _): label
        }
    }
}

/// The sections to show: only rows with something in them, only sections with rows, and the
/// selection (the view's `pick` text) after the part's identity and model.
func shownSections(_ details: PartDetails, view: ViewSpec) -> [DetailSection] {
    var sections = details.sections.compactMap { section -> DetailSection? in
        let rows = section.rows.compactMap(DetailRow.init)
        return rows.isEmpty ? nil : DetailSection(title: section.title, rows: rows)
    }
    let picks = picks(in: view)
    if !picks.isEmpty {
        sections.insert(DetailSection(title: "Selection", rows: picks.map { .copy(label: "Pick", $0) }), at: min(2, sections.count))
    }
    return sections
}

/// The pick text a view lights, one entry per `pick`.
func picks(in view: ViewSpec) -> [String] {
    switch view.options["pick"] {
    case .string(let pick): [pick]
    case .array(let picks): picks.compactMap(\.string)
    default: []
    }
}
