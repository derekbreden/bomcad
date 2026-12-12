import Foundation

/// Any JSON value.
public enum JSONValue: Codable, Hashable, Sendable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() {
            self = .null
        } else if let value = try? container.decode(Bool.self) {
            self = .bool(value)
        } else if let value = try? container.decode(Double.self) {
            self = .number(value)
        } else if let value = try? container.decode(String.self) {
            self = .string(value)
        } else if let value = try? container.decode([JSONValue].self) {
            self = .array(value)
        } else {
            self = .object(try container.decode([String: JSONValue].self))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .null: try container.encodeNil()
        case .bool(let value): try container.encode(value)
        case .number(let value): try container.encode(value)
        case .string(let value): try container.encode(value)
        case .array(let value): try container.encode(value)
        case .object(let value): try container.encode(value)
        }
    }

    /// The value as `JSONSerialization` takes it.
    public var any: Any {
        switch self {
        case .null: NSNull()
        case .bool(let value): value
        case .number(let value): value
        case .string(let value): value
        case .array(let value): value.map(\.any)
        case .object(let value): value.mapValues(\.any)
        }
    }

    public var string: String? { if case .string(let value) = self { value } else { nil } }
    public var number: Double? { if case .number(let value) = self { value } else { nil } }
    public var bool: Bool? { if case .bool(let value) = self { value } else { nil } }
    public var array: [JSONValue]? { if case .array(let value) = self { value } else { nil } }
}

/// What a tab shows: a link as an object (`crates/link/LINKS.md`).
///
/// In JSON it is one flat object: `{"view": "3d", "name": "bracket", "highlight": ["motor"]}`.
public struct ViewSpec: Codable, Hashable, Sendable {
    /// `3d`, `print`, `fit`, `check`, `change`, `guide`, `cost`, `build` or `parts`.
    public var view: String
    /// The part, file, fit, check, change or guide shown, as a link names it.
    public var name: String?
    /// Every other key of the link: camera, hidden solids, section, layer and so on.
    public var options: [String: JSONValue]

    public init(view: String, name: String? = nil, options: [String: JSONValue] = [:]) {
        self.view = view
        self.name = name
        self.options = options
    }

    public init(from decoder: Decoder) throws {
        var all = try decoder.singleValueContainer().decode([String: JSONValue].self)
        guard let view = all.removeValue(forKey: "view")?.string else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "a view needs \"view\""))
        }
        self.view = view
        self.name = all.removeValue(forKey: "name")?.string
        self.options = all
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(object)
    }

    /// The flat object.
    public var object: [String: JSONValue] {
        var all = options
        all["view"] = .string(view)
        if let name { all["name"] = .string(name) }
        return all
    }

    /// The model, print component or pair of solids stays the same while its camera changes.
    public func showsSameThing(as other: ViewSpec) -> Bool {
        guard view == other.view, name == other.name else { return false }
        switch view {
        case "3d":
            return options["file"] == other.options["file"]
        case "fit":
            return options["moving"] == other.options["moving"] && options["fixed"] == other.options["fixed"]
        case "print":
            return options["component"] == other.options["component"] && options["solid"] == other.options["solid"]
        default:
            return true
        }
    }

    /// What a tab on this view says, given the item's `title`: the bare name in 3D, and the
    /// mode after it in Print and Fit ("Bracket · Print"), so two tabs on one item differ.
    public func tabTitle(_ title: String) -> String {
        let mode: String? =
            switch view {
            case "print": "Print"
            case "fit": "Fit"
            default: nil
            }
        guard let mode, !title.isEmpty, title != mode else { return title }
        return "\(title) · \(mode)"
    }
}

/// An open project, as `project.open` answers.
public struct ProjectInfo: Decodable, Hashable, Sendable {
    /// The handle every later request names.
    public let project: String
    public let id: String
    public let name: String
    public let root: String
    /// The places the project has anything for, in the order shown.
    public let places: [String]
    public let problems: [Problem]
    /// How many of each thing the project holds.
    public let counts: Counts?
    public let standing: Standing?

    public struct Standing: Decodable, Hashable, Sendable {
        public let checks: Int
    }

    public init(project: String, id: String, name: String, root: String, places: [String], problems: [Problem] = [], counts: Counts? = nil) {
        self.project = project
        self.id = id
        self.name = name
        self.root = root
        self.places = places
        self.problems = problems
        self.counts = counts
        self.standing = nil
    }

    public struct Counts: Decodable, Hashable, Sendable {
        public let parts: Int
        public let fits: Int
        public let rules: Int
        public let changes: Int
        public let guides: Int

        public init(parts: Int, fits: Int = 0, rules: Int = 0, changes: Int = 0, guides: Int = 0) {
            self.parts = parts
            self.fits = fits
            self.rules = rules
            self.changes = changes
            self.guides = guides
        }
    }

    public struct Problem: Decodable, Hashable, Sendable {
        public let file: String
        public let line: Int?
        public let message: String

        public init(file: String, line: Int? = nil, message: String) {
            self.file = file
            self.line = line
            self.message = message
        }
    }
}

/// One thing in a list: a part, a file, a check, a change or a guide.
public struct Item: Decodable, Hashable, Sendable, Identifiable {
    /// What a link's NAME is.
    public let name: String
    public let title: String
    public let subtitle: String?
    /// `assembly`, `made`, `bought`, `tool` or `file`.
    public let kind: String
    /// The views it has, of `3d`, `print` and `fit`.
    public let views: [String]
    public let marks: Marks?
    /// A PNG in the cache, once drawn.
    public let thumb: String?

    public var id: String { name }

    public var defaultView: ViewSpec {
        ViewSpec(view: views.first ?? "parts", name: name)
    }

    public struct Marks: Decodable, Hashable, Sendable {
        public let print: Bool?
        public let failing: Bool?
        public let assembly: Bool?
    }
}

/// `parts.list`.
public struct PartsList: Decodable, Hashable, Sendable {
    public let sections: [Section]

    public struct Section: Decodable, Hashable, Sendable, Identifiable {
        public let title: String
        public let items: [Item]
        public var id: String { title }
    }
}

/// `part.details`.
public struct PartDetails: Decodable, Hashable, Sendable {
    public let item: Item
    public let sections: [Section]

    public struct Section: Decodable, Hashable, Sendable, Identifiable {
        public let title: String
        public let rows: [Row]
        public var id: String { title }

        public init(title: String, rows: [Row]) {
            self.title = title
            self.rows = rows
        }
    }

    /// One line of details: a value, a list of links, or text to copy.
    public struct Row: Decodable, Hashable, Sendable {
        public let label: String
        public let value: String?
        public let links: [Link]?
        public let copy: String?
        /// The value as a moment, ISO 8601, for the person's own date and time format.
        public let time: String?
        /// Words before the moment, such as "The version read".
        public let lead: String?
        /// The value is code, such as a digest.
        public let code: Bool?
        /// The evidence behind the value, kept out of sight for a tooltip.
        public let help: String?
        public let stale: Bool?

        public init(
            label: String, value: String? = nil, links: [Link]? = nil, copy: String? = nil, time: String? = nil, lead: String? = nil,
            code: Bool? = nil, help: String? = nil, stale: Bool? = nil
        ) {
            self.label = label
            self.value = value
            self.links = links
            self.copy = copy
            self.time = time
            self.lead = lead
            self.code = code
            self.help = help
            self.stale = stale
        }
    }

    public struct Link: Decodable, Hashable, Sendable {
        public let title: String
        public let view: ViewSpec

        public init(title: String, view: ViewSpec) {
            self.title = title
            self.view = view
        }
    }
}
