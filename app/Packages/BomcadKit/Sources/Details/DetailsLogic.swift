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
    var components: [AssemblyComponent] = []
}

/// A section as the inspector shows it.
struct DetailSection: Hashable, Identifiable {
    let title: String
    let rows: [DetailRow]
    var id: String { title }
}

func fitSection(_ section: DetailSection, view: ViewSpec, hasReport: Bool) -> DetailSection? {
    guard view.view == "fit" else { return section }
    if view.options["fixed"] != nil {
        if section.title == "Measured" { return nil }
        if section.title == "Fit", section.rows.allSatisfy({ $0.label == "Pull" }) { return nil }
    }
    guard hasReport, section.title == "Measured" else { return section }
    let rows = section.rows.filter { !["Least clearance", "Travel free", "Interference"].contains($0.label) }
    return rows.isEmpty ? nil : DetailSection(title: section.title, rows: rows)
}

/// One line of details: a value, links to follow, or text to copy.
enum DetailRow: Hashable {
    case value(label: String, String)
    case file(label: String, path: String, guide: ViewSpec?)
    case links(label: String, [PartDetails.Link], more: String?)
    case copy(label: String, String)
    /// Code, such as a digest, set in monospaced type.
    case code(label: String, String)
    /// A value with the evidence behind it kept for a tooltip, such as a slice's verdict.
    case explained(label: String, String, evidence: String)
    case staleSlice(evidence: String)

    /// The row, or nil when it has nothing in it.
    init?(_ row: PartDetails.Row) {
        if row.stale == true {
            self = .staleSlice(evidence: row.help ?? row.value ?? "")
        } else if let links = row.links, !links.isEmpty {
            self = .links(label: row.label, links, more: row.value.flatMap { $0.isEmpty ? nil : $0 })
        } else if let copy = row.copy, !copy.isEmpty {
            self = .copy(label: row.label, copy)
        } else if let time = row.time, let date = moment(time) {
            self = .value(label: row.label, personTime(date, lead: row.lead))
        } else if let value = row.value, !value.isEmpty, let help = row.help, !help.isEmpty {
            self = .explained(label: row.label, value, evidence: help)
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
        case .staleSlice: "Slice"
        case .file(let label, _, _), .value(let label, _), .links(let label, _, _), .copy(let label, _), .code(let label, _),
            .explained(let label, _, _):
            label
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
        let groups = rows.filter { section.title == "Model" && $0.label.hasPrefix(groupPrefix) && $0.label.count > groupPrefix.count }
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
    case .file(_, let path, let guide): return .file(label: name, path: path, guide: guide)
    case .value(_, let value): return .value(label: name, value)
    case .links(_, let links, let more): return .links(label: name, links, more: more)
    case .copy(_, let text): return .copy(label: name, text)
    case .code(_, let text): return .code(label: name, text)
    case .explained(_, let value, let evidence): return .explained(label: name, value, evidence: evidence)
    case .staleSlice: return row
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
    let components: [AssemblyComponent]?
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

func componentLabel(_ text: String) -> (title: String, quantity: String?) {
    guard let divider = text.range(of: " × "), Double(text[..<divider.lowerBound]) != nil else { return (text, nil) }
    return (String(text[divider.upperBound...]), String(text[..<divider.lowerBound]))
}

/// A pick belongs to a component only when a single catalog item matches. In particular,
/// assemblies can have two items that claim the same solid.
struct AssemblyComponent: Decodable, Hashable, Sendable {
    let solids: [String]
    let link: PartDetails.Link
    let print: ViewSpec?

    static func matching(_ solid: String, in components: [Self]) -> Self? {
        var match: Self?
        for component in components {
            guard component.solids.contains(where: { pattern in
                if pattern.contains("*") || pattern.contains("?") {
                    return NSPredicate(format: "SELF LIKE[c] %@", pattern).evaluate(with: solid)
                }
                return pattern.caseInsensitiveCompare(solid) == .orderedSame
            }) else { continue }
            if let match, match.link.view != component.link.view { return nil }
            match = component
        }
        return match
    }
}

/// The exact pick text goes to the pasteboard. The inspector names the solid and describes
/// the selected feature in millimetres, leaving out file names and coordinates.
struct SelectionSummary: Equatable {
    let solid: String?
    let feature: String?

    init(_ pick: String) {
        let lines = pick.components(separatedBy: .newlines)
        let names = Set(lines.filter { $0.hasPrefix("solid: ") }.map { String($0.dropFirst(7)) })
        solid = names.count == 1 ? names.first : nil
        if names.count > 1 {
            feature = "\(names.count) solids"
            return
        }
        feature = lines.compactMap { line -> String? in
            let items = line.components(separatedBy: " · ")
            if line.hasPrefix("face: ") {
                if items[0] == "face: plane" { return "Flat face" }
                if items[0] == "face: curved" { return "Curved face" }
                if items[0] == "face: cylinder", let radius = items.first(where: { $0.hasPrefix("r=") }) {
                    return "Cylinder · radius \(radius.dropFirst(2)) mm"
                }
                return "Face"
            }
            if line.hasPrefix("edge: ") {
                if items[0].hasPrefix("edge: circle ⌀") {
                    return "Circle · \(items[0].dropFirst(13)) mm"
                }
                if let length = items.first(where: { $0.hasPrefix("len ") }) {
                    let kind = items.contains(where: { $0.hasPrefix("arc ") }) ? "Arc" : "Edge"
                    return "\(kind) · \(length.dropFirst(4)) mm"
                }
                return "Edge"
            }
            return nil
        }.first
    }

    var title: String {
        let name = solid.map { $0.replacingOccurrences(of: "_", with: " ") }
        let labels = [name, feature].compactMap { $0 }
        return labels.isEmpty ? "Selected geometry" : labels.joined(separator: " · ")
    }
}

/// Catalog metadata remains available to tools through part.details. Only values with a
/// specific home in the inspector become facts, navigation, or document actions.
func inspectorSections(_ sections: [DetailSection], item: Item?, components: [AssemblyComponent] = []) -> [DetailSection] {
    var result = [DetailSection]()
    var files = [DetailRow]()
    var groups = [PartDetails.Link]()
    for section in sections {
        var rows = section.rows
        switch section.title {
        case "More":
            continue
        case "Selection":
            for case .copy("Pick", let pick) in section.rows {
                guard let solid = SelectionSummary(pick).solid,
                      let component = AssemblyComponent.matching(solid, in: components) else { continue }
                var links = [component.link]
                if let print = component.print {
                    let action = PartDetails.Link(title: "Print \(component.link.title)", view: print)
                    if component.link.view.view == "print" { links = [action] }
                    else { links.append(action) }
                }
                rows.append(.links(label: "Selection", links, more: nil))
            }
            result.insert(DetailSection(title: section.title, rows: rows), at: 0)
            continue
        case "Identity" where item != nil:
            let useful = rows.filter { $0.label == "Maker number" }
            if !useful.isEmpty { result.append(DetailSection(title: "Part details", rows: useful)) }
            continue
        case "Documents":
            rows = section.rows.flatMap { row -> [DetailRow] in
                switch row {
                case .value(let label, let path):
                    return [.file(label: label, path: path, guide: nil)]
                case .links(_, let guides, _):
                    return guides.compactMap { link in
                        guard let path = link.view.name, link.view.view == "guide" else { return nil }
                        return .file(label: link.title, path: path, guide: link.view)
                    }
                default: return []
                }
            }
        case "Check", "Change":
            rows.removeAll { ["Title", "Statement"].contains($0.label) }
        case "Contains and used in", "Related parts":
            for row in rows { result.append(DetailSection(title: row.label, rows: [row])) }
            continue
        case "Groups":
            for row in rows {
                switch row {
                case .links(_, let links, _):
                    groups += links
                case .value(let name, let selectors):
                    guard let item else { continue }
                    let only = selectors.components(separatedBy: ", ").map(JSONValue.string)
                    groups.append(.init(title: name, view: .init(view: "3d", name: item.name, options: ["only": .array(only)])))
                default: break
                }
            }
            continue
        case "Model", "File", "Guide", "Print", "Fit":
            let sources = ["Model": "Model", "File": "Source", "Guide": "Guide", "Print": "Print", "Fit": "Model"]
            for case .value(let key, let path) in rows where ["File", "Path", "Scene"].contains(key) {
                if section.title == "Print" && path.hasSuffix(".json.gz") { continue }
                files.append(.file(label: sources[section.title] ?? key, path: path, guide: nil))
            }
            rows.removeAll {
                ["File", "Path", "Scene", "Title", "Found in", "Triangles", "Triangles from", "Also drawn by"].contains($0.label)
            }
        default: break
        }
        if !rows.isEmpty { result.append(DetailSection(title: section.title, rows: rows)) }
    }
    if !groups.isEmpty { result.append(DetailSection(title: "Groups", rows: [.links(label: "Groups", groups, more: nil)])) }
    if !files.isEmpty { result.append(DetailSection(title: "Files", rows: files)) }
    let priority = ["Selection", "Print", "Model", "Documents"]
    return result.sorted { (priority.firstIndex(of: $0.title) ?? priority.count) < (priority.firstIndex(of: $1.title) ?? priority.count) }
}
