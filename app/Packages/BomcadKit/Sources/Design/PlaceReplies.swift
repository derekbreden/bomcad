import Engine
import Foundation

/// `checks.list` and `check.run`.
public struct ChecksList: Decodable, Hashable, Sendable {
    public let checks: [Check]

    public init(checks: [Check]) {
        self.checks = checks
    }

    /// One thing that can pass or fail.
    public struct Check: Decodable, Hashable, Sendable, Identifiable {
        public let id: String
        /// `rule`, `fit`, `catalog`, `print` or `solids`.
        public let kind: String
        public let title: String
        public let state: CheckState
        /// What was measured, in the engine's words; absent when nothing was.
        public let measured: JSONValue?
        /// What was meant, in the engine's words.
        public let meant: JSONValue?
        /// Why it could not be measured.
        public let reason: String?
        /// What the measure found: the problems, the rule's result, the solids left over.
        public let evidence: JSONValue?
        /// The check itself; a fit's is its `fit` view.
        public let view: ViewSpec?
        /// The view that draws the evidence on a stage; absent when there is nothing to draw.
        public let evidenceView: ViewSpec?

        public init(
            id: String, kind: String = "rule", title: String, state: CheckState, measured: JSONValue? = nil, meant: JSONValue? = nil,
            reason: String? = nil, evidence: JSONValue? = nil, view: ViewSpec? = nil, evidenceView: ViewSpec? = nil
        ) {
            self.id = id
            self.kind = kind
            self.title = title
            self.state = state
            self.measured = measured
            self.meant = meant
            self.reason = reason
            self.evidence = evidence
            self.view = view
            self.evidenceView = evidenceView
        }

        enum CodingKeys: String, CodingKey {
            case id, kind, title, state, measured, meant, reason, evidence, view
            case evidenceView = "evidence_view"
        }

        /// Short labels for the list and detail header. The inspector retains the engine report.
        public var measurementSummary: String? {
            guard case .object(let data) = evidence else { return measured?.lineText }
            func value(_ number: Double) -> String {
                if number != 0 && abs(number) < 0.001 {
                    return number.formatted(.number.precision(.significantDigits(1...3)))
                }
                return number.formatted(.number.precision(.fractionLength(2...3)))
            }
            if kind == "fit", let distance = data["least_mm"]?.number {
                if let overlap = data["interference_mm3"]?.number, overlap > 0 {
                    return "\(value(overlap)) mm³ overlap"
                }
                return "\(value(distance)) mm minimum clearance"
            }
            guard kind == "rule", let amount = data["value"]?.number else { return measured?.lineText }
            switch (data["kind"]?.string, data["unit"]?.string) {
            case ("gap", "mm"): return "\(value(amount)) mm gap"
            case ("move", "mm3"), ("overlap", "mm3"): return "\(value(amount)) mm³ overlap"
            default: return measured?.lineText
            }
        }

        /// The view a click on the check shows: the check by itself.
        public var shownView: ViewSpec { ViewSpec(view: "check", name: id) }
    }
}

/// `changes.list`: recorded changes, and models that changed on disk since the engine last
/// looked.
public struct ChangesList: Decodable, Hashable, Sendable {
    public let changes: [Change]
    public let onDisk: [ModelOnDisk]

    public init(changes: [Change], onDisk: [ModelOnDisk] = []) {
        self.changes = changes
        self.onDisk = onDisk
    }

    enum CodingKeys: String, CodingKey {
        case changes
        case onDisk = "on_disk"
    }

    /// A recorded change; `change.get` adds its prose, cameras and folder.
    public struct Change: Decodable, Hashable, Sendable, Identifiable {
        public let id: String
        public let title: String
        /// ISO 8601, as `entry.md` gives it.
        public let date: String?
        public let commit: String?
        /// The ids of the parts it touched.
        public let parts: [String]
        /// Before and after, paired by leading number.
        public let pairs: [Pair]
        /// Every picture in the folder whose name ends in `-before` or `-after`.
        public let pictures: [String]?
        /// The prose of `entry.md`, after its front matter.
        public let body: String?
        /// `views.json` as written.
        public let views: JSONValue?
        /// The front matter's other keys.
        public let more: [String: JSONValue]?
        /// The change's folder.
        public let dir: String?

        public init(
            id: String, title: String, date: String? = nil, commit: String? = nil, parts: [String] = [], pairs: [Pair] = [],
            pictures: [String]? = nil, body: String? = nil, views: JSONValue? = nil, more: [String: JSONValue]? = nil, dir: String? = nil
        ) {
            self.id = id
            self.title = title
            self.date = date
            self.commit = commit
            self.parts = parts
            self.pairs = pairs
            self.pictures = pictures
            self.body = body
            self.views = views
            self.more = more
            self.dir = dir
        }

        public var shownView: ViewSpec { ViewSpec(view: "change", name: id) }
    }

    /// Two pictures of one change from the same camera.
    public struct Pair: Decodable, Hashable, Sendable {
        /// The leading number the two pictures share, when their names start with one.
        public let number: Int?
        /// What the two pictures share in their names, such as `side` for `side-before.png`.
        public let label: String?
        public let before: String?
        public let after: String?
        /// What the pictures show, when the change says.
        public let caption: String?

        public init(number: Int?, label: String? = nil, before: String?, after: String?, caption: String? = nil) {
            self.number = number
            self.label = label
            self.before = before
            self.after = after
            self.caption = caption
        }
    }

    /// A model file whose size or time changed since the engine last opened the project.
    public struct ModelOnDisk: Decodable, Hashable, Sendable, Identifiable {
        /// From the project's root.
        public let file: String
        /// The part whose model it is.
        public let name: String?
        /// Seconds since 1970.
        public let modified: Double?
        /// Whether the engine keeps the version the file had before, so the two can be compared.
        public let previous: Bool?

        public init(file: String, name: String? = nil, modified: Double? = nil, previous: Bool? = nil) {
            self.file = file
            self.name = name
            self.modified = modified
            self.previous = previous
        }

        public var id: String { file }
        /// The model, compared with the version before when that is kept.
        public var shownView: ViewSpec {
            ViewSpec(view: "3d", name: name ?? file, options: previous == true ? ["compare": .string("difference")] : [:])
        }
    }
}

/// `guides.list`.
public struct GuidesList: Decodable, Hashable, Sendable {
    public let guides: [Guide]

    public init(guides: [Guide]) {
        self.guides = guides
    }

    /// A PDF guide or drawing.
    public struct Guide: Decodable, Hashable, Sendable, Identifiable {
        /// The file from the project's root: what a link's NAME is.
        public let name: String
        public let title: String
        public let summary: String?
        /// `nil` when the engine could not count them.
        public let pages: Int?
        /// The shelf it is shown on.
        public let section: String?
        /// The ids of the parts it is about.
        public let parts: [String]?
        /// The PDF.
        public let path: String
        /// Seconds since 1970.
        public let modified: Double?

        public init(
            name: String, title: String, summary: String? = nil, pages: Int? = nil, section: String? = nil, parts: [String]? = nil,
            path: String, modified: Double? = nil
        ) {
            self.name = name
            self.title = title
            self.summary = summary
            self.pages = pages
            self.section = section
            self.parts = parts
            self.path = path
            self.modified = modified
        }

        public var id: String { name }
        public var shownView: ViewSpec { ViewSpec(view: "guide", name: name) }
    }
}

extension JSONValue {
    /// The value as one line of text: numbers with up to three decimals.
    public var lineText: String? {
        switch self {
        case .string(let text): text
        case .number(let number): number.formatted(.number.precision(.fractionLength(0...3)))
        case .bool(let flag): flag ? "Yes" : "No"
        case .array(let values): values.compactMap(\.lineText).joined(separator: ", ")
        case .null, .object: nil
        }
    }
}
