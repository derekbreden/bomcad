import Design
import Engine
import Foundation

/// The views whose `name` is a part `part.details` describes.
let partViews: Set<String> = ["3d", "print", "parts"]

/// The part `part.details` describes for `view`, if any.
func partName(for view: ViewSpec) -> String? {
    partViews.contains(view.view) ? view.name : nil
}

/// What the inspector shows for a view: a heading, and sections that each have something.
struct ShownDetails: Hashable {
    var title: String
    var subtitle: String?
    /// The catalog item, when this is a part or model.
    var picture: Item?
    /// As the engine gave them; `shownSections` makes them what is shown.
    var sections: [PartDetails.Section]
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
    case links(label: String, [PartDetails.Link], more: String?)
    case copy(label: String, String)
    /// Code, such as a digest, set in monospaced type.
    case code(label: String, String)

    /// The row, or nil when it has nothing in it.
    init?(_ row: PartDetails.Row) {
        if let links = row.links, !links.isEmpty {
            self = .links(label: row.label, links, more: row.value.flatMap { $0.isEmpty ? nil : $0 })
        } else if let copy = row.copy, !copy.isEmpty {
            self = .copy(label: row.label, copy)
        } else if let time = row.time, let date = moment(time) {
            self = .value(label: row.label, personTime(date, lead: row.lead))
        } else if let value = row.value, !value.isEmpty, row.code == true {
            self = .code(label: row.label, value)
        } else if let value = row.value, !value.isEmpty {
            self = .value(label: row.label, counted.contains(row.label) ? grouped(value) : value)
        } else {
            return nil
        }
    }

    var label: String {
        switch self {
        case .value(let label, _), .links(let label, _, _), .copy(let label, _), .code(let label, _): label
        }
    }
}

/// The label the engine gives a row naming one of a model's solid groups: `Group Fasteners`.
private let groupPrefix = "Group "

/// The sections to show: only rows with something in them, only sections with rows, a model's
/// solid groups in a section of their own after the model (as the engine sends them, or split
/// out of the model's rows from an engine that sends them there), and the selection after the part's
/// identity and model.
func shownSections(_ sections: [PartDetails.Section], pick: String?) -> [DetailSection] {
    var out: [DetailSection] = []
    for section in sections {
        let rows = section.rows.compactMap(DetailRow.init)
        let groups = rows.filter { $0.label.hasPrefix(groupPrefix) && $0.label.count > groupPrefix.count }
        let rest = rows.filter { !groups.contains($0) }
        if !rest.isEmpty { out.append(DetailSection(title: section.title, rows: rest)) }
        if !groups.isEmpty {
            out.append(DetailSection(title: "Groups", rows: groups.map(renamedGroup)))
        }
    }
    let engineSelection = out.first { $0.title == "Selection" }
    out.removeAll { $0.title == "Selection" }
    let selection = pick.flatMap { $0.isEmpty ? nil : DetailSection(title: "Selection", rows: [.copy(label: "Pick", $0)]) } ?? engineSelection
    if let selection {
        let after = out.firstIndex { !["Identity", "Model", "Groups"].contains($0.title) } ?? out.count
        out.insert(selection, at: after)
    }
    return out
}

private func renamedGroup(_ row: DetailRow) -> DetailRow {
    let name = String(row.label.dropFirst(groupPrefix.count))
    switch row {
    case .value(_, let value): return .value(label: name, value)
    case .links(_, let links, let more): return .links(label: name, links, more: more)
    case .copy(_, let text): return .copy(label: name, text)
    case .code(_, let text): return .code(label: name, text)
    }
}

/// An ISO 8601 moment: with its zone, or without one in the person's own zone (as a slicer
/// writes it), or a date alone.
func moment(_ text: String) -> Date? {
    let zoned = ISO8601DateFormatter()
    if let date = zoned.date(from: text) { return date }
    let local = ISO8601DateFormatter()
    local.timeZone = .current
    local.formatOptions = [.withFullDate, .withTime, .withDashSeparatorInDate, .withColonSeparatorInTime]
    return local.date(from: text) ?? changeDate(text)
}

/// Rows whose value is a count, written with the person's digit grouping.
private let counted: Set<String> = ["Triangles", "Layers", "Solids", "Pages", "Parts"]

/// A whole number with the person's digit grouping (`9,345,678`); anything else as it is.
func grouped(_ value: String) -> String {
    guard let number = Int(value) else { return value }
    return number.formatted(.number.grouping(.automatic))
}

/// A moment in the person's own date and time format: medium date and short time, "Today" and
/// "Yesterday" where the system says so; after `lead` when given ("The version read today at
/// 12:00 PM").
func personTime(_ date: Date, lead: String?, locale: Locale = .current, timeZone: TimeZone = .current) -> String {
    let formatter = DateFormatter()
    formatter.locale = locale
    formatter.timeZone = timeZone
    formatter.dateStyle = .medium
    formatter.timeStyle = .short
    formatter.doesRelativeDateFormatting = true
    var text = formatter.string(from: date)
    guard let lead else { return text }
    formatter.doesRelativeDateFormatting = false
    if text != formatter.string(from: date), let first = text.first {
        text = first.lowercased() + text.dropFirst()
    }
    return "\(lead) \(text)"
}

/// The whole pick text of what is selected: the stage's selection, or else the view's `pick`
/// lines, one under another.
func pickText(stage: String?, view: ViewSpec) -> String? {
    if let stage, !stage.isEmpty { return stage }
    let lines = picks(in: view)
    return lines.isEmpty ? nil : lines.joined(separator: "\n")
}

/// The pick text a view lights, one entry per `pick`.
func picks(in view: ViewSpec) -> [String] {
    switch view.options["pick"] {
    case .string(let pick): [pick]
    case .array(let picks): picks.compactMap(\.string)
    default: []
    }
}

/// The reply to the request for any view's details.
struct ViewDetails: Decodable, Hashable, Sendable {
    let title: String?
    let subtitle: String?
    let item: Item?
    let sections: [PartDetails.Section]
}

/// A check's details, read from its entry in `checks.list`.
func checkSections(_ check: ChecksList.Check) -> [PartDetails.Section] {
    var rows: [PartDetails.Row] = [.init(label: "State", value: check.state.title)]
    if let measured = check.measured?.lineText { rows.append(.init(label: "Measured", value: measured)) }
    if let meant = check.meant?.lineText { rows.append(.init(label: "Meant", value: meant)) }
    if check.state == .unmeasured, let reason = check.reason { rows.append(.init(label: "Why not", value: reason)) }
    rows.append(.init(label: "Kind", value: check.kind))
    var sections = [PartDetails.Section(title: "Check", rows: rows)]
    if let evidence = check.evidenceView {
        sections.append(PartDetails.Section(title: "Evidence", rows: [.init(label: "Shown", links: [.init(title: evidenceTitle(evidence), view: evidence)])]))
    }
    return sections
}

private func evidenceTitle(_ view: ViewSpec) -> String {
    let name = view.name ?? ""
    switch view.view {
    case "fit": return "Fit of \(name)"
    case "print": return "Print of \(name)"
    default: return "\(name) in 3D"
    }
}

/// A guide's details, read from its entry in `guides.list`.
func guideSections(_ guide: GuidesList.Guide) -> [PartDetails.Section] {
    var rows: [PartDetails.Row] = []
    if let summary = guide.summary { rows.append(.init(label: "Summary", value: summary)) }
    if let pages = guide.pages { rows.append(.init(label: "Pages", value: String(pages))) }
    rows.append(.init(label: "File", value: guide.name))
    var sections = [PartDetails.Section(title: "Guide", rows: rows)]
    if let parts = guide.parts, !parts.isEmpty {
        sections.append(
            PartDetails.Section(
                title: "About", rows: [.init(label: "Parts", links: parts.map { .init(title: $0, view: ViewSpec(view: "3d", name: $0)) })]))
    }
    return sections
}

/// The project's details, for a view of a whole place.
func projectSections(_ project: ProjectInfo) -> [PartDetails.Section] {
    var rows: [PartDetails.Row] = [.init(label: "Name", value: project.name), .init(label: "Folder", value: (project.root as NSString).lastPathComponent)]
    if let counts = project.counts {
        let held: [(String, Int)] = [("Parts", counts.parts), ("Rules", counts.rules), ("Fits", counts.fits), ("Changes", counts.changes), ("Guides", counts.guides)]
        rows += held.filter { $0.1 > 0 }.map { .init(label: $0.0, value: String($0.1)) }
    }
    if !project.problems.isEmpty { rows.append(.init(label: "Problems", value: String(project.problems.count))) }
    return [PartDetails.Section(title: "Project", rows: rows)]
}

/// A recorded change's details, read from its entry in `changes.list`.
func changeSections(_ change: ChangesList.Change) -> [PartDetails.Section] {
    var rows: [PartDetails.Row] = []
    if let date = changeDate(change.date) {
        rows.append(.init(label: "Date", value: date.formatted(date: .abbreviated, time: .shortened)))
    }
    if let commit = change.commit { rows.append(.init(label: "Commit", copy: commit)) }
    rows.append(.init(label: "Pictures", value: String(picturePairs(of: change).count)))
    var sections = [PartDetails.Section(title: "Change", rows: rows)]
    if !change.parts.isEmpty {
        sections.append(
            PartDetails.Section(
                title: "Parts changed",
                rows: [.init(label: "Parts", links: change.parts.map { .init(title: $0, view: ViewSpec(view: "3d", name: $0)) })]))
    }
    return sections
}

/// Keep the inspector focused on the active selection and the assembly's actual contents.
/// The part heading already presents its identity.
func inspectorSections(_ sections: [DetailSection], item: Item?) -> [DetailSection] {
    var result = [DetailSection]()
    for section in sections {
        switch section.title {
        case "Selection":
            result.insert(section, at: 0)
        case "Identity" where item != nil:
            let rows = section.rows.filter { !["Name", "Kind", "Description", "Id"].contains($0.label) }
            if !rows.isEmpty { result.append(DetailSection(title: "Part details", rows: rows)) }
        case "Check", "Guide", "Change":
            let rows = section.rows.filter { !["Title", "Statement"].contains($0.label) }
            if !rows.isEmpty { result.append(DetailSection(title: section.title, rows: rows)) }
        case "Contains and used in":
            for row in section.rows { result.append(DetailSection(title: row.label, rows: [row])) }
        case "Model":
            let rows = section.rows.filter { $0.label != "File" } + section.rows.filter { $0.label == "File" }
            result.append(DetailSection(title: section.title, rows: rows))
        default:
            result.append(section)
        }
    }
    return result.filter { $0.title != "Groups" } + result.filter { $0.title == "Groups" }
}

func componentLabel(_ text: String) -> (title: String, quantity: String?) {
    guard let divider = text.range(of: " × "), Double(text[..<divider.lowerBound]) != nil else { return (text, nil) }
    return (String(text[divider.upperBound...]), String(text[..<divider.lowerBound]))
}
