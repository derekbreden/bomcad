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
func shownSections(
    _ sections: [PartDetails.Section],
    pick: String?,
    selection: SelectionDetails? = nil,
    item: Item? = nil,
    components: [AssemblyComponent] = [],
    stageBox: BoundingBoxMm? = nil
) -> [DetailSection] {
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
    let resolvedPick = pick ?? selection?.pick
    let selectionSection: DetailSection?
    if let resolvedPick, !resolvedPick.isEmpty {
        let props = SelectionProperties(
            pick: resolvedPick, live: selection, item: item, components: components, stageBox: stageBox
        )
        selectionSection = DetailSection(title: "Selection", rows: props.rows)
    } else {
        selectionSection = engineSelection
    }
    if let selectionSection, !selectionSection.rows.isEmpty {
        let after = out.firstIndex { !["Identity", "Model", "Groups"].contains($0.title) } ?? out.count
        out.insert(selectionSection, at: after)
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

/// Dual metric/imperial formatting for screenshot-legible CAD measurements.
enum DualUnits {
    static let mmPerInch = 25.4

    static func length(_ mm: Double, mmPlaces: Int = 2, inPlaces: Int = 3) -> String {
        String(format: "%.\(mmPlaces)f mm (%.\(inPlaces)f in)", mm, mm / mmPerInch)
    }

    static func pointMm(_ p: [Double]) -> String {
        String(format: "X %.3f, Y %.3f, Z %.3f mm", p[0], p[1], p[2])
    }

    static func pointIn(_ p: [Double]) -> String {
        String(format: "X %.4f, Y %.4f, Z %.4f in", p[0] / mmPerInch, p[1] / mmPerInch, p[2] / mmPerInch)
    }

    static func sizeMm(_ s: [Double]) -> String {
        String(format: "%.2f × %.2f × %.2f mm", s[0], s[1], s[2])
    }

    static func sizeIn(_ s: [Double]) -> String {
        String(format: "%.3f × %.3f × %.3f in", s[0] / mmPerInch, s[1] / mmPerInch, s[2] / mmPerInch)
    }

    static func boundsMm(_ box: BoundingBoxMm) -> String? {
        guard box.min.count == 3, box.max.count == 3 else { return nil }
        return String(
            format: "X [%.2f, %.2f] · Y [%.2f, %.2f] · Z [%.2f, %.2f] mm",
            box.min[0], box.max[0], box.min[1], box.max[1], box.min[2], box.max[2]
        )
    }

    /// Appends an inch conversion to `"A × B × C mm"` model size strings when not already present.
    static func annotateSize(_ text: String) -> String {
        guard !text.contains(" in"), text.hasSuffix(" mm") else { return text }
        let body = text.dropLast(3)
        let parts = body.components(separatedBy: " × ").compactMap { Double($0.trimmingCharacters(in: .whitespaces)) }
        guard parts.count == 3 else { return text }
        return "\(text) (\(sizeIn(parts)))"
    }
}

/// Structured, screenshot-legible properties of a 3D selection (solid, part ID, face/edge ID,
/// world coordinates, bounding box, and dual mm/in measurements).
struct SelectionProperties: Equatable {
    let rawPick: String
    let solid: String?
    let solidCount: Int
    let partID: String?
    let featureLabel: String?
    let measurement: String?
    let worldPointMm: [Double]?
    let boundingBox: BoundingBoxMm?
    let matchedComponent: AssemblyComponent?

    init(
        pick: String,
        live: SelectionDetails? = nil,
        item: Item? = nil,
        components: [AssemblyComponent] = [],
        stageBox: BoundingBoxMm? = nil
    ) {
        rawPick = pick.trimmingCharacters(in: .whitespacesAndNewlines)
        let lines = pick.components(separatedBy: .newlines)
        let names = Set(lines.filter { $0.hasPrefix("solid: ") }.map { String($0.dropFirst(7)) })
        if let liveSolid = live?.solid, !liveSolid.isEmpty {
            solid = liveSolid
            solidCount = max(1, names.count)
        } else {
            solidCount = names.count
            solid = names.count == 1 ? names.first : nil
        }

        let matched = solid.flatMap { AssemblyComponent.matching($0, in: components) }
        matchedComponent = matched

        if let p = live?.part, !p.isEmpty {
            partID = p
        } else if let compID = matched?.link.view.name, !compID.isEmpty {
            partID = compID
        } else if let item, item.kind != "file", !item.name.isEmpty {
            partID = item.name
        } else {
            partID = nil
        }

        var feat: String?
        var meas: String?
        if solidCount > 1 {
            feat = "\(solidCount) solids"
        } else {
            for line in lines {
                let items = line.components(separatedBy: " · ")
                if line.hasPrefix("face: ") {
                    let facePrefix = live?.faceIndex.map { "Face #\($0) · " } ?? "Face · "
                    if items[0] == "face: plane" {
                        feat = "\(facePrefix)Flat plane"
                    } else if items[0] == "face: curved" {
                        feat = "\(facePrefix)Curved surface"
                    } else if items[0] == "face: cylinder" {
                        feat = "\(facePrefix)Cylinder"
                        if let radius = items.first(where: { $0.hasPrefix("r=") }),
                           let r = Double(radius.dropFirst(2))
                        {
                            meas = "R \(DualUnits.length(r, mmPlaces: 3, inPlaces: 4)) · ⌀\(DualUnits.length(r * 2, mmPlaces: 3, inPlaces: 4))"
                        }
                    } else {
                        feat = live?.faceIndex.map { "Face #\($0)" } ?? "Face"
                    }
                    break
                }
                if line.hasPrefix("edge: ") {
                    if items[0].hasPrefix("edge: circle ⌀") {
                        feat = "Edge · Circle"
                        if let d = Double(items[0].dropFirst(14)) {
                            meas = "⌀\(DualUnits.length(d, mmPlaces: 3, inPlaces: 4))"
                        }
                    } else if let length = items.first(where: { $0.hasPrefix("len ") }),
                              let len = Double(length.dropFirst(4))
                    {
                        if let arc = items.first(where: { $0.hasPrefix("arc r=") }),
                           let r = Double(arc.dropFirst(6))
                        {
                            feat = "Edge · Arc"
                            meas = "L \(DualUnits.length(len, mmPlaces: 3, inPlaces: 4)) · R \(DualUnits.length(r, mmPlaces: 3, inPlaces: 4))"
                        } else {
                            feat = "Edge · Straight"
                            meas = DualUnits.length(len, mmPlaces: 3, inPlaces: 4)
                        }
                    } else {
                        feat = "Edge"
                    }
                    break
                }
            }
            if feat == nil {
                if let idx = live?.faceIndex {
                    feat = "Face #\(idx)"
                } else if live?.mode == "edge" {
                    feat = "Edge"
                } else if solid != nil {
                    feat = "Solid"
                }
            }
        }
        featureLabel = feat
        measurement = meas

        if let pt = live?.pointMm, pt.count == 3 {
            worldPointMm = pt
        } else {
            worldPointMm = Self.parsePoint(from: lines)
        }

        if let parsedBox = Self.parseBox(from: lines) {
            boundingBox = parsedBox
        } else {
            boundingBox = live?.box ?? stageBox
        }
    }

    var title: String {
        let name = solid.map { $0.replacingOccurrences(of: "_", with: " ") }
        let labels = [name, featureLabel].compactMap { $0 }
        return labels.isEmpty ? "Selected geometry" : labels.joined(separator: " · ")
    }

    var rows: [DetailRow] {
        var result: [DetailRow] = []
        if let solid {
            result.append(.code(label: "Solid", solid))
        } else if solidCount > 1 {
            result.append(.value(label: "Solids", "\(solidCount) selected"))
        }
        if let partID {
            result.append(.code(label: "Part ID", partID))
        }
        if let featureLabel {
            result.append(.value(label: "Feature", featureLabel))
        }
        if let measurement {
            result.append(.value(label: "Measured", measurement))
        }
        if let pt = worldPointMm, pt.count == 3 {
            result.append(.code(label: "World (mm)", DualUnits.pointMm(pt)))
            result.append(.code(label: "World (in)", DualUnits.pointIn(pt)))
        }
        if let box = boundingBox, let size = box.size {
            result.append(.value(label: "Box (mm)", DualUnits.sizeMm(size)))
            result.append(.value(label: "Box (in)", DualUnits.sizeIn(size)))
        }
        if let component = matchedComponent {
            var links = [component.link]
            if let print = component.print {
                let action = PartDetails.Link(title: "Print \(component.link.title)", view: print)
                if component.link.view.view == "print" { links = [action] }
                else { links.append(action) }
            }
            result.append(.links(label: "Selection", links, more: nil))
        }
        if result.isEmpty, !rawPick.isEmpty {
            result.append(.value(label: "Feature", rawPick))
        }
        return result
    }

    private static func parsePoint(from lines: [String]) -> [Double]? {
        for prefix in ["click: ", "face: "] {
            if let line = lines.first(where: { $0.hasPrefix(prefix) }),
               let pt = extractXYZ(String(line.dropFirst(prefix.count)))
            {
                return pt
            }
        }
        for marker in ["thru ", "near ", "center ", "axis "] {
            for line in lines {
                if let range = line.range(of: marker),
                   let pt = extractXYZ(String(line[range.upperBound...]))
                {
                    return pt
                }
            }
        }
        return nil
    }

    private static func parseBox(from lines: [String]) -> BoundingBoxMm? {
        guard let line = lines.first(where: { $0.hasPrefix("box: ") }) else { return nil }
        let body = String(line.dropFirst(5))
        let halves = body.components(separatedBy: " to ")
        guard halves.count == 2,
              let a = extractXYZ(halves[0]),
              let b = extractXYZ(halves[1])
        else { return nil }
        let lo = [min(a[0], b[0]), min(a[1], b[1]), min(a[2], b[2])]
        let hi = [max(a[0], b[0]), max(a[1], b[1]), max(a[2], b[2])]
        return BoundingBoxMm(min: lo, max: hi)
    }

    private static func extractXYZ(_ text: String) -> [Double]? {
        let tokens = text.split(separator: " ")
        var x: Double?
        var y: Double?
        var z: Double?
        for tok in tokens {
            if tok.hasPrefix("x="), x == nil { x = Double(tok.dropFirst(2)) }
            else if tok.hasPrefix("y="), y == nil { y = Double(tok.dropFirst(2)) }
            else if tok.hasPrefix("z="), z == nil { z = Double(tok.dropFirst(2)) }
            if let x, let y, let z { return [x, y, z] }
        }
        return nil
    }
}

/// Catalog metadata remains available to tools through part.details. Only values with a
/// specific home in the inspector become facts, navigation, or document actions.
func inspectorSections(
    _ sections: [DetailSection],
    item: Item?,
    components: [AssemblyComponent] = [],
    stageBox: BoundingBoxMm? = nil
) -> [DetailSection] {
    var result = [DetailSection]()
    var files = [DetailRow]()
    var groups = [PartDetails.Link]()
    var hasModelSection = false
    for section in sections {
        var rows = section.rows
        switch section.title {
        case "More":
            continue
        case "Selection":
            rows.removeAll { row in
                if case .copy("Pick", _) = row { return true }
                return false
            }
            if !rows.isEmpty {
                result.insert(DetailSection(title: section.title, rows: rows), at: 0)
            }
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
            if section.title == "Model" {
                hasModelSection = true
                rows = rows.map { row in
                    if case .value("Size", let val) = row {
                        return .value(label: "Size", DualUnits.annotateSize(val))
                    }
                    return row
                }
                if let stageBox, let bounds = DualUnits.boundsMm(stageBox) {
                    if !rows.contains(where: { $0.label == "Size" }), let size = stageBox.size {
                        rows.append(.value(label: "Size (mm)", DualUnits.sizeMm(size)))
                        rows.append(.value(label: "Size (in)", DualUnits.sizeIn(size)))
                    }
                    rows.append(.code(label: "Bounds", bounds))
                }
            }
        default: break
        }
        if !rows.isEmpty { result.append(DetailSection(title: section.title, rows: rows)) }
    }
    if !hasModelSection, let stageBox, let size = stageBox.size {
        var boxRows: [DetailRow] = [
            .value(label: "Size (mm)", DualUnits.sizeMm(size)),
            .value(label: "Size (in)", DualUnits.sizeIn(size)),
        ]
        if let bounds = DualUnits.boundsMm(stageBox) {
            boxRows.append(.code(label: "Bounds", bounds))
        }
        result.append(DetailSection(title: "Model", rows: boxRows))
    }
    if !groups.isEmpty { result.append(DetailSection(title: "Groups", rows: [.links(label: "Groups", groups, more: nil)])) }
    if !files.isEmpty { result.append(DetailSection(title: "Files", rows: files)) }
    let priority = ["Selection", "Print", "Model", "Documents"]
    return result.sorted { (priority.firstIndex(of: $0.title) ?? priority.count) < (priority.firstIndex(of: $1.title) ?? priority.count) }
}
