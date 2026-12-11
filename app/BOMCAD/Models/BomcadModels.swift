import Foundation

// MARK: - Flexible JSON Decoding Helpers

/// Dynamic coding key allowing resilient decoding across snake_case, camelCase, and fallback keys.
struct FlexibleKey: CodingKey {
    var stringValue: String
    var intValue: Int?

    init?(stringValue: String) {
        self.stringValue = stringValue
        self.intValue = nil
    }

    init?(intValue: Int) {
        self.stringValue = String(intValue)
        self.intValue = intValue
    }

    init(_ string: String) {
        self.stringValue = string
        self.intValue = nil
    }
}

extension KeyedDecodingContainer where Key == FlexibleKey {
    func decodeString(_ keys: String..., default fallback: String = "") -> String {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent(String.self, forKey: k) {
                return v
            }
        }
        return fallback
    }

    func decodeOptionalString(_ keys: String...) -> String? {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent(String.self, forKey: k) {
                return v
            }
        }
        return nil
    }

    func decodeDouble(_ keys: String..., default fallback: Double = 0) -> Double {
        decodeOptionalDouble(keys) ?? fallback
    }

    func decodeOptionalDouble(_ keys: String...) -> Double? {
        decodeOptionalDouble(keys)
    }

    private func decodeOptionalDouble(_ keys: [String]) -> Double? {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent(Double.self, forKey: k) {
                return v
            }
            if let v = try? decodeIfPresent(Int.self, forKey: k) {
                return Double(v)
            }
            if let s = try? decodeIfPresent(String.self, forKey: k), let parsed = Double(s) {
                return parsed
            }
        }
        return nil
    }

    func decodeFloat(_ keys: String..., default fallback: Float = 0) -> Float {
        decodeOptionalFloat(keys) ?? fallback
    }

    func decodeOptionalFloat(_ keys: String...) -> Float? {
        decodeOptionalFloat(keys)
    }

    private func decodeOptionalFloat(_ keys: [String]) -> Float? {
        if let d = decodeOptionalDouble(keys) {
            return Float(d)
        }
        return nil
    }

    func decodeInt(_ keys: String..., default fallback: Int = 0) -> Int {
        decodeOptionalInt(keys) ?? fallback
    }

    func decodeOptionalInt(_ keys: String...) -> Int? {
        decodeOptionalInt(keys)
    }

    private func decodeOptionalInt(_ keys: [String]) -> Int? {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent(Int.self, forKey: k) {
                return v
            }
            if let v = try? decodeIfPresent(UInt64.self, forKey: k) {
                return Int(clamping: v)
            }
            if let v = try? decodeIfPresent(Double.self, forKey: k) {
                return Int(v)
            }
        }
        return nil
    }

    func decodeUInt32(_ keys: String..., default fallback: UInt32 = 0) -> UInt32 {
        decodeOptionalUInt32(keys) ?? fallback
    }

    func decodeOptionalUInt32(_ keys: String...) -> UInt32? {
        decodeOptionalUInt32(keys)
    }

    private func decodeOptionalUInt32(_ keys: [String]) -> UInt32? {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent(UInt32.self, forKey: k) {
                return v
            }
            if let v = try? decodeIfPresent(Int.self, forKey: k), v >= 0 {
                return UInt32(clamping: v)
            }
        }
        return nil
    }

    func decodeUInt16(_ keys: String..., default fallback: UInt16 = 0) -> UInt16 {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent(UInt16.self, forKey: k) {
                return v
            }
            if let v = try? decodeIfPresent(Int.self, forKey: k), v >= 0 {
                return UInt16(clamping: v)
            }
        }
        return fallback
    }

    func decodeUInt64(_ keys: String..., default fallback: UInt64 = 0) -> UInt64 {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent(UInt64.self, forKey: k) {
                return v
            }
            if let v = try? decodeIfPresent(Int.self, forKey: k), v >= 0 {
                return UInt64(v)
            }
        }
        return fallback
    }

    func decodeBool(_ keys: String..., default fallback: Bool = false) -> Bool {
        decodeOptionalBool(keys) ?? fallback
    }

    func decodeOptionalBool(_ keys: String...) -> Bool? {
        decodeOptionalBool(keys)
    }

    private func decodeOptionalBool(_ keys: [String]) -> Bool? {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent(Bool.self, forKey: k) {
                return v
            }
        }
        return nil
    }

    func decodeArray<T: Decodable>(_ keys: String..., as type: T.Type = T.self) -> [T] {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent([T].self, forKey: k) {
                return v
            }
        }
        return []
    }

    func decodeDict<V: Decodable>(_ keys: String..., as type: V.Type = V.self) -> [String: V] {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent([String: V].self, forKey: k) {
                return v
            }
        }
        return [:]
    }

    func decodeValue<T: Decodable>(_ keys: String..., as type: T.Type = T.self) -> T? {
        for key in keys {
            let k = FlexibleKey(key)
            if let v = try? decodeIfPresent(T.self, forKey: k) {
                return v
            }
        }
        return nil
    }
}

/// Sendable arbitrary JSON value for optional unstructured metadata fields.
public enum JSONValue: Codable, Hashable, Sendable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    public init(from decoder: Decoder) throws {
        let single = try decoder.singleValueContainer()
        if single.decodeNil() {
            self = .null
        } else if let b = try? single.decode(Bool.self) {
            self = .bool(b)
        } else if let d = try? single.decode(Double.self) {
            self = .number(d)
        } else if let s = try? single.decode(String.self) {
            self = .string(s)
        } else if let a = try? single.decode([JSONValue].self) {
            self = .array(a)
        } else if let o = try? single.decode([String: JSONValue].self) {
            self = .object(o)
        } else {
            self = .null
        }
    }

    public func encode(to encoder: Encoder) throws {
        var single = encoder.singleValueContainer()
        switch self {
        case .null: try single.encodeNil()
        case .bool(let b): try single.encode(b)
        case .number(let d): try single.encode(d)
        case .string(let s): try single.encode(s)
        case .array(let a): try single.encode(a)
        case .object(let o): try single.encode(o)
        }
    }
}

// MARK: - Top-Level Places & Sub-Modes

public enum BomcadPlace: String, CaseIterable, Identifiable, Codable, Hashable, Sendable {
    case parts
    case changes
    case guides
    case cost
    case build
    case agent

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .parts: return "Parts"
        case .changes: return "Changes"
        case .guides: return "Guides"
        case .cost: return "Cost"
        case .build: return "Build"
        case .agent: return "Your agent"
        }
    }

    public var subtitle: String {
        switch self {
        case .parts: return "Everything in the project, by how you get it"
        case .changes: return "Each change, before and after"
        case .guides: return "Assembly instructions and shop references"
        case .cost: return "Plan the next machine"
        case .build: return "What can we build?"
        case .agent: return "Connects to the app itself"
        }
    }

    public var systemImage: String {
        switch self {
        case .parts: return "shippingbox"
        case .changes: return "arrow.left.arrow.right.square"
        case .guides: return "book.closed"
        case .cost: return "chart.line.uptrend.xyaxis"
        case .build: return "hammer"
        case .agent: return "sparkles"
        }
    }

    public init?(deepLinkValue: String) {
        switch deepLinkValue.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "parts", "part", "materials", "bom":
            self = .parts
        case "changes", "change", "changelog":
            self = .changes
        case "guides", "guide", "docs", "drawings":
            self = .guides
        case "cost", "costs", "pricing":
            self = .cost
        case "build", "builds", "stock", "inventory":
            self = .build
        case "agent", "your-agent", "your_agent", "mcp":
            self = .agent
        default:
            return nil
        }
    }
}

public enum PartSubMode: String, CaseIterable, Identifiable, Codable, Hashable, Sendable {
    case view3D = "3d"
    case print = "print"
    case fit = "fit"
    case drawing = "drawing"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .view3D: return "3D"
        case .print: return "Print"
        case .fit: return "Fit"
        case .drawing: return "Drawing"
        }
    }

    public var systemImage: String {
        switch self {
        case .view3D: return "cube"
        case .print: return "printer"
        case .fit: return "ruler"
        case .drawing: return "doc.richtext"
        }
    }

    public init?(queryValue: String) {
        switch queryValue.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "3d", "view3d", "model", "cad":
            self = .view3D
        case "print", "plate", "gcode", "slicer":
            self = .print
        case "fit", "fits", "clearance":
            self = .fit
        case "drawing", "drawings", "pdf", "2d":
            self = .drawing
        default:
            return nil
        }
    }
}

// MARK: - Project Overview

public struct ProjectStats: Codable, Hashable, Sendable {
    public var partsCount: Int
    public var materialsCount: Int
    public var platesCount: Int
    public var changesCount: Int
    public var guidesCount: Int
    public var drawingsCount: Int
    public var fitsCount: Int
    public var checksPassed: Int
    public var checksWarn: Int
    public var checksFail: Int

    public init(
        partsCount: Int = 0,
        materialsCount: Int = 0,
        platesCount: Int = 0,
        changesCount: Int = 0,
        guidesCount: Int = 0,
        drawingsCount: Int = 0,
        fitsCount: Int = 0,
        checksPassed: Int = 0,
        checksWarn: Int = 0,
        checksFail: Int = 0
    ) {
        self.partsCount = partsCount
        self.materialsCount = materialsCount
        self.platesCount = platesCount
        self.changesCount = changesCount
        self.guidesCount = guidesCount
        self.drawingsCount = drawingsCount
        self.fitsCount = fitsCount
        self.checksPassed = checksPassed
        self.checksWarn = checksWarn
        self.checksFail = checksFail
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        partsCount = c.decodeInt("parts_count", "partsCount")
        materialsCount = c.decodeInt("materials_count", "materialsCount", default: partsCount)
        platesCount = c.decodeInt("plates_count", "platesCount", "print_plates_count")
        changesCount = c.decodeInt("changes_count", "changesCount")
        guidesCount = c.decodeInt("guides_count", "guidesCount")
        drawingsCount = c.decodeInt("drawings_count", "drawingsCount")
        fitsCount = c.decodeInt("fits_count", "fitsCount")
        checksPassed = c.decodeInt("checks_passed", "checksPassed")
        checksWarn = c.decodeInt("checks_warn", "checksWarn")
        checksFail = c.decodeInt("checks_fail", "checksFail")
    }

    public var openIssuesCount: Int {
        checksWarn + checksFail
    }
}

public struct ModelEntry: Identifiable, Codable, Hashable, Sendable {
    public var key: String
    public var name: String
    public var path: String
    public var format: String
    public var materialId: String?

    public var id: String { key }

    public init(
        key: String = "",
        name: String = "",
        path: String = "",
        format: String = "",
        materialId: String? = nil
    ) {
        self.key = key
        self.name = name
        self.path = path
        self.format = format
        self.materialId = materialId
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        key = c.decodeString("key", "id")
        name = c.decodeString("name", "label", default: key)
        path = c.decodeString("path", "file")
        format = c.decodeString("format")
        materialId = c.decodeOptionalString("material_id", "materialId")
    }
}

public typealias ModelSummary = ModelEntry

public struct ProjectOverview: Codable, Hashable, Sendable {
    public var name: String
    public var isSample: Bool
    public var rootPath: String
    public var stats: ProjectStats
    public var defaultModelKey: String?
    public var modelsList: [ModelEntry]

    public var models: [ModelEntry] { modelsList }

    public init(
        name: String = "BOMCAD",
        isSample: Bool = true,
        rootPath: String = "",
        stats: ProjectStats = ProjectStats(),
        defaultModelKey: String? = nil,
        modelsList: [ModelEntry] = []
    ) {
        self.name = name
        self.isSample = isSample
        self.rootPath = rootPath
        self.stats = stats
        self.defaultModelKey = defaultModelKey
        self.modelsList = modelsList
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        name = c.decodeString("name", "title", default: "Untitled Project")
        isSample = c.decodeBool("is_sample", "isSample")
        rootPath = c.decodeString("root_path", "rootPath")
        stats = c.decodeValue("stats", as: ProjectStats.self) ?? ProjectStats()
        defaultModelKey = c.decodeOptionalString("default_model_key", "defaultModelKey")
        modelsList = c.decodeArray("models_list", "modelsList", "models", as: ModelEntry.self)
    }
}

// MARK: - Parts & Materials

public struct ComponentGroupRef: Identifiable, Codable, Hashable, Sendable {
    public var name: String
    public var bodyPrefixes: [String]

    public var id: String { name }

    public init(name: String = "", bodyPrefixes: [String] = []) {
        self.name = name
        self.bodyPrefixes = bodyPrefixes
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        name = c.decodeString("name")
        bodyPrefixes = c.decodeArray("body_prefixes", "bodyPrefixes", as: String.self)
    }
}

public struct MaterialModelRef: Identifiable, Codable, Hashable, Sendable {
    public var file: String
    public var modelType: String?
    public var context: Bool
    public var componentGroups: [ComponentGroupRef]

    public var id: String { file }

    public init(
        file: String = "",
        modelType: String? = nil,
        context: Bool = false,
        componentGroups: [ComponentGroupRef] = []
    ) {
        self.file = file
        self.modelType = modelType
        self.context = context
        self.componentGroups = componentGroups
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        file = c.decodeString("file", "path", "model_key", "modelKey")
        modelType = c.decodeOptionalString("type", "model_type", "modelType")
        context = c.decodeBool("context")
        componentGroups = c.decodeArray("component_groups", "componentGroups", as: ComponentGroupRef.self)
    }
}

public struct MaterialDocumentRef: Identifiable, Codable, Hashable, Sendable {
    public var title: String
    public var path: String
    public var kind: String?

    public var id: String { path.isEmpty ? title : path }

    public init(title: String = "", path: String = "", kind: String? = nil) {
        self.title = title
        self.path = path
        self.kind = kind
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        path = c.decodeString("path")
        title = c.decodeString("title", default: (path as NSString).lastPathComponent)
        kind = c.decodeOptionalString("kind")
    }
}

public typealias MaterialDocRef = MaterialDocumentRef

public struct MaterialPlacementRef: Identifiable, Codable, Hashable, Sendable {
    public var label: String
    public var bodies: [String]

    public var id: String { label.isEmpty ? bodies.joined(separator: ",") : label }

    public init(label: String = "", bodies: [String] = []) {
        self.label = label
        self.bodies = bodies
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        label = c.decodeString("label")
        bodies = c.decodeArray("bodies", as: String.self)
    }
}

public struct BomChildRef: Identifiable, Codable, Hashable, Sendable {
    public var material: String
    public var quantity: Double?
    public var unit: String?
    public var prefix: String?
    public var bodies: [String]
    public var placements: [MaterialPlacementRef]
    public var when: [String: String]?
    public var note: String?
    public var source: String?

    public var id: String {
        let suffix = prefix ?? bodies.first ?? ""
        return suffix.isEmpty ? material : "\(material)::\(suffix)"
    }

    public init(
        material: String = "",
        quantity: Double? = nil,
        unit: String? = nil,
        prefix: String? = nil,
        bodies: [String] = [],
        placements: [MaterialPlacementRef] = [],
        when: [String: String]? = nil,
        note: String? = nil,
        source: String? = nil
    ) {
        self.material = material
        self.quantity = quantity
        self.unit = unit
        self.prefix = prefix
        self.bodies = bodies
        self.placements = placements
        self.when = when
        self.note = note
        self.source = source
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        material = c.decodeString("material", "material_id", "materialId")
        quantity = c.decodeOptionalDouble("quantity", "qty")
        unit = c.decodeOptionalString("unit")
        prefix = c.decodeOptionalString("prefix")
        bodies = c.decodeArray("bodies", as: String.self)
        placements = c.decodeArray("placements", as: MaterialPlacementRef.self)
        when = c.decodeValue("when", as: [String: String].self)
        note = c.decodeOptionalString("note", "notes")
        source = c.decodeOptionalString("source")
    }
}

public typealias MaterialBomItem = BomChildRef

public struct MaterialRelationRef: Identifiable, Codable, Hashable, Sendable {
    public var material: String
    public var kind: String
    public var bodies: [String]
    public var note: String?

    public var id: String { "\(kind):\(material)" }

    public init(material: String = "", kind: String = "", bodies: [String] = [], note: String? = nil) {
        self.material = material
        self.kind = kind
        self.bodies = bodies
        self.note = note
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        material = c.decodeString("material", "material_id", "materialId")
        kind = c.decodeString("kind")
        bodies = c.decodeArray("bodies", as: String.self)
        note = c.decodeOptionalString("note")
    }
}

public struct WhereUsedRef: Identifiable, Codable, Hashable, Sendable {
    public var materialId: String
    public var description: String
    public var path: [String]
    public var quantity: Double?
    public var unit: String?
    public var direct: Bool

    public var id: String { "\(materialId):\(path.joined(separator: "/"))" }

    public init(
        materialId: String = "",
        description: String = "",
        path: [String] = [],
        quantity: Double? = nil,
        unit: String? = nil,
        direct: Bool = true
    ) {
        self.materialId = materialId
        self.description = description
        self.path = path
        self.quantity = quantity
        self.unit = unit
        self.direct = direct
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        materialId = c.decodeString("material_id", "materialId")
        description = c.decodeString("description", "name", default: materialId)
        path = c.decodeArray("path", as: String.self)
        quantity = c.decodeOptionalDouble("quantity", "qty")
        unit = c.decodeOptionalString("unit")
        direct = c.decodeBool("direct", default: true)
    }
}

public struct MaterialCostElement: Identifiable, Codable, Hashable, Sendable {
    public var kind: String
    public var label: String
    public var section: String?
    public var usd: Double?
    public var minutes: Double?
    public var href: String?
    public var measureValue: Double?
    public var measureUnit: String?

    public var id: String { "\(kind):\(label):\(section ?? "")" }

    public init(
        kind: String = "",
        label: String = "",
        section: String? = nil,
        usd: Double? = nil,
        minutes: Double? = nil,
        href: String? = nil,
        measureValue: Double? = nil,
        measureUnit: String? = nil
    ) {
        self.kind = kind
        self.label = label
        self.section = section
        self.usd = usd
        self.minutes = minutes
        self.href = href
        self.measureValue = measureValue
        self.measureUnit = measureUnit
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        kind = c.decodeString("kind")
        label = c.decodeString("label")
        section = c.decodeOptionalString("section")
        usd = c.decodeOptionalDouble("usd")
        minutes = c.decodeOptionalDouble("minutes")
        href = c.decodeOptionalString("href")
        measureValue = c.decodeOptionalDouble("measure_value", "measureValue")
        measureUnit = c.decodeOptionalString("measure_unit", "measureUnit")
    }
}

public struct MaterialCostSummary: Codable, Hashable, Sendable {
    public var directUsd: Double
    public var directMinutes: Double
    public var rollupPartsUsd: Double
    public var rollupLaborUsd: Double
    public var rollupMinutes: Double
    public var rollupTotalUsd: Double
    public var costed: Bool
    public var elements: [MaterialCostElement]

    public init(
        directUsd: Double = 0,
        directMinutes: Double = 0,
        rollupPartsUsd: Double = 0,
        rollupLaborUsd: Double = 0,
        rollupMinutes: Double = 0,
        rollupTotalUsd: Double = 0,
        costed: Bool = false,
        elements: [MaterialCostElement] = []
    ) {
        self.directUsd = directUsd
        self.directMinutes = directMinutes
        self.rollupPartsUsd = rollupPartsUsd
        self.rollupLaborUsd = rollupLaborUsd
        self.rollupMinutes = rollupMinutes
        self.rollupTotalUsd = rollupTotalUsd
        self.costed = costed
        self.elements = elements
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        directUsd = c.decodeDouble("direct_usd", "directUsd", "unit_cost_usd")
        directMinutes = c.decodeDouble("direct_minutes", "directMinutes")
        rollupPartsUsd = c.decodeDouble("rollup_parts_usd", "rollupPartsUsd")
        rollupLaborUsd = c.decodeDouble("rollup_labor_usd", "rollupLaborUsd")
        rollupMinutes = c.decodeDouble("rollup_minutes", "rollupMinutes")
        rollupTotalUsd = c.decodeDouble("rollup_total_usd", "rollupTotalUsd", default: directUsd)
        costed = c.decodeBool("costed", default: rollupTotalUsd > 0 || directUsd > 0)
        elements = c.decodeArray("elements", as: MaterialCostElement.self)
    }
}

public struct MaterialStockSummary: Codable, Hashable, Sendable {
    public var status: String
    public var onHand: Double?
    public var available: Double?
    public var incoming: Double
    public var reserved: Double
    public var unit: String
    public var maxBuildable: Int?
    public var estimated: Bool
    public var asOf: String?
    public var note: String?
    public var resourceId: String?

    public init(
        status: String = "unknown",
        onHand: Double? = nil,
        available: Double? = nil,
        incoming: Double = 0,
        reserved: Double = 0,
        unit: String = "ea",
        maxBuildable: Int? = nil,
        estimated: Bool = false,
        asOf: String? = nil,
        note: String? = nil,
        resourceId: String? = nil
    ) {
        self.status = status
        self.onHand = onHand
        self.available = available
        self.incoming = incoming
        self.reserved = reserved
        self.unit = unit
        self.maxBuildable = maxBuildable
        self.estimated = estimated
        self.asOf = asOf
        self.note = note
        self.resourceId = resourceId
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        status = c.decodeString("status", default: "unknown")
        onHand = c.decodeOptionalDouble("on_hand", "onHand")
        available = c.decodeOptionalDouble("available")
        incoming = c.decodeDouble("incoming", "on_order", "onOrder")
        reserved = c.decodeDouble("reserved")
        unit = c.decodeString("unit", default: "ea")
        maxBuildable = c.decodeOptionalInt("max_buildable", "maxBuildable")
        estimated = c.decodeBool("estimated")
        asOf = c.decodeOptionalString("as_of", "asOf")
        note = c.decodeOptionalString("note")
        resourceId = c.decodeOptionalString("resource_id", "resourceId")
    }
}

public struct MaterialItem: Identifiable, Codable, Hashable, Sendable {
    public var id: String
    public var description: String
    public var shortName: String?
    public var kind: String
    public var manufacturerNumber: String?
    public var aliases: [String]
    /// `"print_plate" | "made_to_order" | "off_the_shelf" | "assembly" | "tooling" | "other"`
    public var acquisitionGroup: String
    public var provider: String?
    public var models: [MaterialModelRef]
    public var documents: [MaterialDocumentRef]
    public var bomItems: [BomChildRef]
    public var relations: [MaterialRelationRef]
    public var whereUsed: [WhereUsedRef]
    public var cost: MaterialCostSummary?
    public var stock: MaterialStockSummary?
    public var thumbnailPath: String?
    public var hasPrint: Bool
    public var hasFit: Bool
    public var hasDrawing: Bool
    public var primaryModelKey: String?
    public var pcb: String?

    public var displayName: String {
        if let shortName, !shortName.isEmpty { return shortName }
        return description.isEmpty ? id : description
    }

    public var acquisitionLabel: String {
        switch acquisitionGroup {
        case "print_plate": return "3D Printed"
        case "made_to_order": return "Made to Order"
        case "off_the_shelf": return "Off the Shelf"
        case "assembly": return "Assembly"
        case "tooling": return "Tooling"
        default: return acquisitionGroup.replacingOccurrences(of: "_", with: " ").capitalized
        }
    }

    public init(
        id: String = "",
        description: String = "",
        shortName: String? = nil,
        kind: String = "part",
        manufacturerNumber: String? = nil,
        aliases: [String] = [],
        acquisitionGroup: String = "other",
        provider: String? = nil,
        models: [MaterialModelRef] = [],
        documents: [MaterialDocumentRef] = [],
        bomItems: [BomChildRef] = [],
        relations: [MaterialRelationRef] = [],
        whereUsed: [WhereUsedRef] = [],
        cost: MaterialCostSummary? = nil,
        stock: MaterialStockSummary? = nil,
        thumbnailPath: String? = nil,
        hasPrint: Bool = false,
        hasFit: Bool = false,
        hasDrawing: Bool = false,
        primaryModelKey: String? = nil,
        pcb: String? = nil
    ) {
        self.id = id
        self.description = description
        self.shortName = shortName
        self.kind = kind
        self.manufacturerNumber = manufacturerNumber
        self.aliases = aliases
        self.acquisitionGroup = acquisitionGroup
        self.provider = provider
        self.models = models
        self.documents = documents
        self.bomItems = bomItems
        self.relations = relations
        self.whereUsed = whereUsed
        self.cost = cost
        self.stock = stock
        self.thumbnailPath = thumbnailPath
        self.hasPrint = hasPrint
        self.hasFit = hasFit
        self.hasDrawing = hasDrawing
        self.primaryModelKey = primaryModelKey
        self.pcb = pcb
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        id = c.decodeString("id")
        description = c.decodeString("description", "name", default: id)
        shortName = c.decodeOptionalString("short_name", "shortName")
        kind = c.decodeString("kind", default: "part")
        manufacturerNumber = c.decodeOptionalString("manufacturer_number", "manufacturerNumber", "mpn")
        aliases = c.decodeArray("aliases", as: String.self)
        acquisitionGroup = c.decodeString("acquisition_group", "acquisitionGroup", default: "other")
        provider = c.decodeOptionalString("provider", "supplier")
        models = c.decodeArray("models", as: MaterialModelRef.self)
        documents = c.decodeArray("documents", as: MaterialDocumentRef.self)
        bomItems = c.decodeArray("bom_items", "bomItems", "children", as: BomChildRef.self)
        relations = c.decodeArray("relations", as: MaterialRelationRef.self)
        whereUsed = c.decodeArray("where_used", "whereUsed", as: WhereUsedRef.self)
        cost = c.decodeValue("cost", as: MaterialCostSummary.self)
        stock = c.decodeValue("stock", as: MaterialStockSummary.self)
        thumbnailPath = c.decodeOptionalString("thumbnail_path", "thumbnailPath")
        hasPrint = c.decodeBool("has_print", "hasPrint")
        hasFit = c.decodeBool("has_fit", "hasFit")
        hasDrawing = c.decodeBool("has_drawing", "hasDrawing")
        primaryModelKey = c.decodeOptionalString("primary_model_key", "primaryModelKey", "model_key", "modelKey")
        pcb = c.decodeOptionalString("pcb")
    }
}

public struct AssemblyEntry: Identifiable, Codable, Hashable, Sendable {
    public var id: String
    public var label: String
    public var modelKey: String
    public var materialId: String?
    public var note: String
    public var thumbnailPath: String?
    public var children: [AssemblyEntry]

    public init(
        id: String = "",
        label: String = "",
        modelKey: String = "",
        materialId: String? = nil,
        note: String = "",
        thumbnailPath: String? = nil,
        children: [AssemblyEntry] = []
    ) {
        self.id = id
        self.label = label
        self.modelKey = modelKey
        self.materialId = materialId
        self.note = note
        self.thumbnailPath = thumbnailPath
        self.children = children
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        id = c.decodeString("id")
        label = c.decodeString("label", "name", default: id)
        modelKey = c.decodeString("model_key", "modelKey")
        materialId = c.decodeOptionalString("material_id", "materialId")
        note = c.decodeString("note")
        thumbnailPath = c.decodeOptionalString("thumbnail_path", "thumbnailPath")
        children = c.decodeArray("children", as: AssemblyEntry.self)
    }
}

public struct PartsResponse: Codable, Hashable, Sendable {
    public var roots: [String]
    public var costRoot: String?
    public var defaultModelKey: String?
    public var materials: [MaterialItem]
    public var assemblies: [AssemblyEntry]
    public var models: [ModelEntry]

    public init(
        roots: [String] = [],
        costRoot: String? = nil,
        defaultModelKey: String? = nil,
        materials: [MaterialItem] = [],
        assemblies: [AssemblyEntry] = [],
        models: [ModelEntry] = []
    ) {
        self.roots = roots
        self.costRoot = costRoot
        self.defaultModelKey = defaultModelKey
        self.materials = materials
        self.assemblies = assemblies
        self.models = models
    }

    public init(from decoder: Decoder) throws {
        if let single = try? decoder.singleValueContainer(),
           let bareList = try? single.decode([MaterialItem].self) {
            self.init(materials: bareList)
            return
        }
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        self.init(
            roots: c.decodeArray("roots", as: String.self),
            costRoot: c.decodeOptionalString("cost_root", "costRoot"),
            defaultModelKey: c.decodeOptionalString("default_model_key", "defaultModelKey"),
            materials: c.decodeArray("materials", "items", "parts", as: MaterialItem.self),
            assemblies: c.decodeArray("assemblies", as: AssemblyEntry.self),
            models: c.decodeArray("models", "models_list", as: ModelEntry.self)
        )
    }
}

// MARK: - Changes

public struct ChangeMark: Identifiable, Codable, Hashable, Sendable {
    public var x: Double
    public var y: Double
    public var r: Double?
    public var label: String

    public var id: String { "\(label)@\(x),\(y)" }

    public init(x: Double = 0, y: Double = 0, r: Double? = nil, label: String = "") {
        self.x = x
        self.y = y
        self.r = r
        self.label = label
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        x = c.decodeDouble("x")
        y = c.decodeDouble("y")
        r = c.decodeOptionalDouble("r", "radius")
        label = c.decodeString("label")
    }
}

public struct ChangeView: Identifiable, Codable, Hashable, Sendable {
    public var name: String
    public var caption: String
    public var before: String
    public var after: String
    public var beforePath: String
    public var afterPath: String
    public var width: Int
    public var height: Int
    public var marks: [ChangeMark]

    public var id: String { name.isEmpty ? "\(beforePath)->\(afterPath)" : name }

    public init(
        name: String = "",
        caption: String = "",
        before: String = "",
        after: String = "",
        beforePath: String = "",
        afterPath: String = "",
        width: Int = 0,
        height: Int = 0,
        marks: [ChangeMark] = []
    ) {
        self.name = name
        self.caption = caption
        self.before = before
        self.after = after
        self.beforePath = beforePath
        self.afterPath = afterPath
        self.width = width
        self.height = height
        self.marks = marks
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        name = c.decodeString("name", "title")
        caption = c.decodeString("caption")
        before = c.decodeString("before")
        after = c.decodeString("after")
        beforePath = c.decodeString("before_path", "beforePath", "before_image_path")
        afterPath = c.decodeString("after_path", "afterPath", "after_image_path")
        width = c.decodeInt("width")
        height = c.decodeInt("height")
        marks = c.decodeArray("marks", as: ChangeMark.self)
    }
}

public struct ChangeEntry: Identifiable, Codable, Hashable, Sendable {
    public var id: String
    public var title: String
    public var lede: String
    public var date: String
    public var displayDate: String
    public var commits: [String]
    public var modelPath: String?
    public var bodyMarkdown: String
    public var views: [ChangeView]

    public init(
        id: String = "",
        title: String = "",
        lede: String = "",
        date: String = "",
        displayDate: String = "",
        commits: [String] = [],
        modelPath: String? = nil,
        bodyMarkdown: String = "",
        views: [ChangeView] = []
    ) {
        self.id = id
        self.title = title
        self.lede = lede
        self.date = date
        self.displayDate = displayDate
        self.commits = commits
        self.modelPath = modelPath
        self.bodyMarkdown = bodyMarkdown
        self.views = views
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        id = c.decodeString("id")
        title = c.decodeString("title", default: id)
        lede = c.decodeString("lede", "summary")
        date = c.decodeString("date")
        displayDate = c.decodeString("display_date", "displayDate", default: date)
        commits = c.decodeArray("commits", as: String.self)
        modelPath = c.decodeOptionalString("model_path", "modelPath")
        bodyMarkdown = c.decodeString("body_markdown", "bodyMarkdown", "body")
        views = c.decodeArray("views", as: ChangeView.self)
    }
}

// MARK: - Guides & Drawings

public struct GuideDocument: Identifiable, Codable, Hashable, Sendable {
    public var id: String
    public var path: String
    public var absolutePath: String
    public var title: String
    public var subtitle: String
    public var pages: Int
    /// `"guide" | "drawing"`
    public var kind: String
    public var coverPath: String?
    public var bytes: UInt64
    public var ownerMaterialId: String?

    public var isDrawing: Bool { kind.lowercased() == "drawing" }

    public init(
        id: String = "",
        path: String = "",
        absolutePath: String = "",
        title: String = "",
        subtitle: String = "",
        pages: Int = 0,
        kind: String = "guide",
        coverPath: String? = nil,
        bytes: UInt64 = 0,
        ownerMaterialId: String? = nil
    ) {
        self.id = id
        self.path = path
        self.absolutePath = absolutePath
        self.title = title
        self.subtitle = subtitle
        self.pages = pages
        self.kind = kind
        self.coverPath = coverPath
        self.bytes = bytes
        self.ownerMaterialId = ownerMaterialId
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        path = c.decodeString("path")
        id = c.decodeString("id", default: path)
        absolutePath = c.decodeString("absolute_path", "absolutePath", default: path)
        title = c.decodeString("title", default: (path as NSString).lastPathComponent)
        subtitle = c.decodeString("subtitle", "summary")
        pages = c.decodeInt("pages")
        kind = c.decodeString("kind", default: "guide")
        coverPath = c.decodeOptionalString("cover_path", "coverPath")
        bytes = c.decodeUInt64("bytes")
        ownerMaterialId = c.decodeOptionalString("owner_material_id", "ownerMaterialId")
    }
}

// MARK: - Cost Dashboard

public struct InvestmentRow: Identifiable, Codable, Hashable, Sendable {
    public var name: String
    public var costUsd: Double

    public var id: String { name }

    public init(name: String = "", costUsd: Double = 0) {
        self.name = name
        self.costUsd = costUsd
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        name = c.decodeString("name")
        costUsd = c.decodeDouble("cost_usd", "costUsd", "amount_usd")
    }
}

public struct CostLineItem: Identifiable, Codable, Hashable, Sendable {
    public var name: String
    public var qty: Double
    public var countable: Bool
    public var rawQty: String
    public var costUsd: Double?
    public var sections: [Int]

    public var id: String { "\(name):\(rawQty)" }

    public init(
        name: String = "",
        qty: Double = 0,
        countable: Bool = true,
        rawQty: String = "",
        costUsd: Double? = nil,
        sections: [Int] = []
    ) {
        self.name = name
        self.qty = qty
        self.countable = countable
        self.rawQty = rawQty
        self.costUsd = costUsd
        self.sections = sections
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        name = c.decodeString("name")
        qty = c.decodeDouble("qty", "quantity")
        countable = c.decodeBool("countable", default: true)
        rawQty = c.decodeString("raw_qty", "rawQty", default: "\(qty)")
        costUsd = c.decodeOptionalDouble("cost_usd", "costUsd", "extended_cost_usd")
        sections = c.decodeArray("sections", as: Int.self)
    }
}

public typealias CostCategoryPart = CostLineItem

public struct CostCategory: Identifiable, Codable, Hashable, Sendable {
    public var tag: String
    public var name: String
    public var sumUsd: Double
    public var sharePct: Double
    public var parts: [CostLineItem]

    public var id: String { tag.isEmpty ? name : tag }
    public var items: [CostLineItem] { parts }

    public init(
        tag: String = "",
        name: String = "",
        sumUsd: Double = 0,
        sharePct: Double = 0,
        parts: [CostLineItem] = []
    ) {
        self.tag = tag
        self.name = name
        self.sumUsd = sumUsd
        self.sharePct = sharePct
        self.parts = parts
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        tag = c.decodeString("tag", "id")
        name = c.decodeString("name", default: tag)
        sumUsd = c.decodeDouble("sum_usd", "sumUsd", "total_usd")
        sharePct = c.decodeDouble("share_pct", "sharePct", "share_percent")
        parts = c.decodeArray("parts", "items", as: CostLineItem.self)
    }
}

public struct LaborRunSpec: Codable, Hashable, Sendable {
    public var setupMinutes: Double
    public var runKind: String
    public var cap: Int?
    public var eachMinutes: Double
    public var piece: String
    public var perMachine: Int

    public init(
        setupMinutes: Double = 0,
        runKind: String = "",
        cap: Int? = nil,
        eachMinutes: Double = 0,
        piece: String = "",
        perMachine: Int = 1
    ) {
        self.setupMinutes = setupMinutes
        self.runKind = runKind
        self.cap = cap
        self.eachMinutes = eachMinutes
        self.piece = piece
        self.perMachine = perMachine
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        setupMinutes = c.decodeDouble("setup_minutes", "setupMinutes")
        runKind = c.decodeString("run_kind", "runKind")
        cap = c.decodeOptionalInt("cap")
        eachMinutes = c.decodeDouble("each_minutes", "eachMinutes")
        piece = c.decodeString("piece")
        perMachine = c.decodeInt("per_machine", "perMachine", default: 1)
    }
}

public struct LaborOpRow: Identifiable, Codable, Hashable, Sendable {
    public var name: String
    public var cards: String
    public var minutes: Double
    public var costUsd: Double
    public var run: LaborRunSpec?

    public var id: String { "\(name):\(cards)" }

    public init(
        name: String = "",
        cards: String = "",
        minutes: Double = 0,
        costUsd: Double = 0,
        run: LaborRunSpec? = nil
    ) {
        self.name = name
        self.cards = cards
        self.minutes = minutes
        self.costUsd = costUsd
        self.run = run
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        name = c.decodeString("name")
        cards = c.decodeString("cards")
        minutes = c.decodeDouble("minutes")
        costUsd = c.decodeDouble("cost_usd", "costUsd")
        run = c.decodeValue("run", as: LaborRunSpec.self)
    }
}

public struct LaborCategory: Identifiable, Codable, Hashable, Sendable {
    public var section: Int
    public var name: String
    public var minutes: Double
    public var costUsd: Double
    public var ops: [LaborOpRow]

    public var id: String { "\(section):\(name)" }

    public init(
        section: Int = 0,
        name: String = "",
        minutes: Double = 0,
        costUsd: Double = 0,
        ops: [LaborOpRow] = []
    ) {
        self.section = section
        self.name = name
        self.minutes = minutes
        self.costUsd = costUsd
        self.ops = ops
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        section = c.decodeInt("section")
        name = c.decodeString("name")
        minutes = c.decodeDouble("minutes", "minutes_per_unit")
        costUsd = c.decodeDouble("cost_usd", "costUsd", "cost_per_unit_usd")
        ops = c.decodeArray("ops", as: LaborOpRow.self)
    }
}

public struct MachineProcess: Identifiable, Codable, Hashable, Sendable {
    public var section: String
    public var name: String
    public var machine: String
    public var hours: Double

    public var id: String { "\(section):\(name):\(machine)" }

    public init(section: String = "", name: String = "", machine: String = "", hours: Double = 0) {
        self.section = section
        self.name = name
        self.machine = machine
        self.hours = hours
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        section = c.decodeString("section")
        name = c.decodeString("name")
        machine = c.decodeString("machine")
        hours = c.decodeDouble("hours")
    }
}

public typealias MachineProcessRow = MachineProcess

public struct UnitForecastCounts: Codable, Hashable, Sendable {
    public var stock: Int
    public var estimate: Int
    public var incoming: Int
    public var planned: Int
    public var short: Int
    public var unknown: Int

    public init(
        stock: Int = 0,
        estimate: Int = 0,
        incoming: Int = 0,
        planned: Int = 0,
        short: Int = 0,
        unknown: Int = 0
    ) {
        self.stock = stock
        self.estimate = estimate
        self.incoming = incoming
        self.planned = planned
        self.short = short
        self.unknown = unknown
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        stock = c.decodeInt("stock")
        estimate = c.decodeInt("estimate")
        incoming = c.decodeInt("incoming")
        planned = c.decodeInt("planned")
        short = c.decodeInt("short")
        unknown = c.decodeInt("unknown")
    }
}

public struct UnitForecastPoint: Identifiable, Codable, Hashable, Sendable {
    public var unit: Int
    public var counts: UnitForecastCounts
    public var totalLines: Int
    public var extraPartsUsd: Double
    public var baselinePartsUsd: Double
    public var unquoted: Int
    public var unavailable: Int
    public var ready: Bool
    public var covered: Bool

    public var id: Int { unit }

    public init(
        unit: Int = 1,
        counts: UnitForecastCounts = UnitForecastCounts(),
        totalLines: Int = 0,
        extraPartsUsd: Double = 0,
        baselinePartsUsd: Double = 0,
        unquoted: Int = 0,
        unavailable: Int = 0,
        ready: Bool = false,
        covered: Bool = false
    ) {
        self.unit = unit
        self.counts = counts
        self.totalLines = totalLines
        self.extraPartsUsd = extraPartsUsd
        self.baselinePartsUsd = baselinePartsUsd
        self.unquoted = unquoted
        self.unavailable = unavailable
        self.ready = ready
        self.covered = covered
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        unit = c.decodeInt("unit", "units", default: 1)
        counts = c.decodeValue("counts", as: UnitForecastCounts.self) ?? UnitForecastCounts()
        totalLines = c.decodeInt("total_lines", "totalLines")
        extraPartsUsd = c.decodeDouble("extra_parts_usd", "extraPartsUsd")
        baselinePartsUsd = c.decodeDouble("baseline_parts_usd", "baselinePartsUsd")
        unquoted = c.decodeInt("unquoted")
        unavailable = c.decodeInt("unavailable")
        ready = c.decodeBool("ready")
        covered = c.decodeBool("covered")
    }
}

public struct PurchasePackChoice: Identifiable, Codable, Hashable, Sendable {
    public var count: Int
    public var label: String
    public var quantity: Double
    public var costUsd: Double
    public var available: Bool

    public var id: String { "\(count)x\(label)" }

    public init(
        count: Int = 1,
        label: String = "",
        quantity: Double = 0,
        costUsd: Double = 0,
        available: Bool = true
    ) {
        self.count = count
        self.label = label
        self.quantity = quantity
        self.costUsd = costUsd
        self.available = available
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        count = c.decodeInt("count", default: 1)
        label = c.decodeString("label")
        quantity = c.decodeDouble("quantity")
        costUsd = c.decodeDouble("cost_usd", "costUsd")
        available = c.decodeBool("available", default: true)
    }
}

public struct ShortageRow: Identifiable, Codable, Hashable, Sendable {
    public var resourceId: String
    public var name: String
    public var category: String
    public var supplier: String
    public var unit: String
    public var status: String
    public var needed: Double
    public var available: Double?
    public var incoming: Double
    public var shortfall: Double?
    public var estimatedCostUsd: Double?
    public var packages: [PurchasePackChoice]
    public var uses: [String]
    public var note: String
    public var href: String?

    public var id: String { resourceId.isEmpty ? name : resourceId }

    public init(
        resourceId: String = "",
        name: String = "",
        category: String = "",
        supplier: String = "",
        unit: String = "ea",
        status: String = "short",
        needed: Double = 0,
        available: Double? = nil,
        incoming: Double = 0,
        shortfall: Double? = nil,
        estimatedCostUsd: Double? = nil,
        packages: [PurchasePackChoice] = [],
        uses: [String] = [],
        note: String = "",
        href: String? = nil
    ) {
        self.resourceId = resourceId
        self.name = name
        self.category = category
        self.supplier = supplier
        self.unit = unit
        self.status = status
        self.needed = needed
        self.available = available
        self.incoming = incoming
        self.shortfall = shortfall
        self.estimatedCostUsd = estimatedCostUsd
        self.packages = packages
        self.uses = uses
        self.note = note
        self.href = href
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        resourceId = c.decodeString("resource_id", "resourceId", "material_id", "id")
        name = c.decodeString("name", default: resourceId)
        category = c.decodeString("category")
        supplier = c.decodeString("supplier")
        unit = c.decodeString("unit", default: "ea")
        status = c.decodeString("status", default: "short")
        needed = c.decodeDouble("needed", "required")
        available = c.decodeOptionalDouble("available", "on_hand")
        incoming = c.decodeDouble("incoming", "on_order")
        shortfall = c.decodeOptionalDouble("shortfall", "short")
        estimatedCostUsd = c.decodeOptionalDouble("estimated_cost_usd", "estimatedCostUsd", "reorder_cost_usd")
        packages = c.decodeArray("packages", as: PurchasePackChoice.self)
        uses = c.decodeArray("uses", as: String.self)
        note = c.decodeString("note")
        href = c.decodeOptionalString("href")
    }
}

public struct PartRollupRow: Identifiable, Codable, Hashable, Sendable {
    public var materialId: String
    public var description: String
    public var kind: String
    public var partsUsd: Double
    public var laborUsd: Double
    public var minutes: Double
    public var totalUsd: Double
    public var costed: Bool

    public var id: String { materialId }

    public init(
        materialId: String = "",
        description: String = "",
        kind: String = "",
        partsUsd: Double = 0,
        laborUsd: Double = 0,
        minutes: Double = 0,
        totalUsd: Double = 0,
        costed: Bool = false
    ) {
        self.materialId = materialId
        self.description = description
        self.kind = kind
        self.partsUsd = partsUsd
        self.laborUsd = laborUsd
        self.minutes = minutes
        self.totalUsd = totalUsd
        self.costed = costed
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        materialId = c.decodeString("material_id", "materialId", "id")
        description = c.decodeString("description", "name", default: materialId)
        kind = c.decodeString("kind", "category")
        partsUsd = c.decodeDouble("parts_usd", "partsUsd")
        laborUsd = c.decodeDouble("labor_usd", "laborUsd")
        minutes = c.decodeDouble("minutes")
        totalUsd = c.decodeDouble("total_usd", "totalUsd", "extended_cost_usd")
        costed = c.decodeBool("costed", default: totalUsd > 0)
    }
}

public struct CostDashboard: Codable, Hashable, Sendable {
    public var finish: String
    public var horizon: Int
    public var stockAsOf: String?
    public var checkedAt: String?
    public var taxRate: Double
    public var partial: Bool
    public var partsTotalUsd: Double
    public var bomLineCount: Int
    public var unpricedLineCount: Int
    public var laborMinutes: Double
    public var laborUsd: Double
    public var laborRatePerHour: Double
    public var laborOpCount: Int
    public var batchSize: Int?
    public var unitCostUsd: Double
    public var recoveryCostUsd: Double?
    public var printHours: Double
    public var printWallHours: Double
    public var printers: Int
    public var unitsPerYear: Int
    public var turnDays: Double
    public var investmentTotalUsd: Double?
    public var investmentRows: [InvestmentRow]
    public var salePriceUsd: Double
    public var contributionUsd: Double
    public var breakEvenLow: Int?
    public var breakEvenHigh: Int?
    public var categories: [CostCategory]
    public var laborCategories: [LaborCategory]
    public var machineProcesses: [MachineProcess]
    public var units: [UnitForecastPoint]
    public var shortagesForHorizon: [ShortageRow]
    public var partRollups: [PartRollupRow]

    public init(
        finish: String = "",
        horizon: Int = 5,
        stockAsOf: String? = nil,
        checkedAt: String? = nil,
        taxRate: Double = 0,
        partial: Bool = false,
        partsTotalUsd: Double = 0,
        bomLineCount: Int = 0,
        unpricedLineCount: Int = 0,
        laborMinutes: Double = 0,
        laborUsd: Double = 0,
        laborRatePerHour: Double = 0,
        laborOpCount: Int = 0,
        batchSize: Int? = nil,
        unitCostUsd: Double = 0,
        recoveryCostUsd: Double? = nil,
        printHours: Double = 0,
        printWallHours: Double = 0,
        printers: Int = 1,
        unitsPerYear: Int = 0,
        turnDays: Double = 0,
        investmentTotalUsd: Double? = nil,
        investmentRows: [InvestmentRow] = [],
        salePriceUsd: Double = 0,
        contributionUsd: Double = 0,
        breakEvenLow: Int? = nil,
        breakEvenHigh: Int? = nil,
        categories: [CostCategory] = [],
        laborCategories: [LaborCategory] = [],
        machineProcesses: [MachineProcess] = [],
        units: [UnitForecastPoint] = [],
        shortagesForHorizon: [ShortageRow] = [],
        partRollups: [PartRollupRow] = []
    ) {
        self.finish = finish
        self.horizon = horizon
        self.stockAsOf = stockAsOf
        self.checkedAt = checkedAt
        self.taxRate = taxRate
        self.partial = partial
        self.partsTotalUsd = partsTotalUsd
        self.bomLineCount = bomLineCount
        self.unpricedLineCount = unpricedLineCount
        self.laborMinutes = laborMinutes
        self.laborUsd = laborUsd
        self.laborRatePerHour = laborRatePerHour
        self.laborOpCount = laborOpCount
        self.batchSize = batchSize
        self.unitCostUsd = unitCostUsd
        self.recoveryCostUsd = recoveryCostUsd
        self.printHours = printHours
        self.printWallHours = printWallHours
        self.printers = printers
        self.unitsPerYear = unitsPerYear
        self.turnDays = turnDays
        self.investmentTotalUsd = investmentTotalUsd
        self.investmentRows = investmentRows
        self.salePriceUsd = salePriceUsd
        self.contributionUsd = contributionUsd
        self.breakEvenLow = breakEvenLow
        self.breakEvenHigh = breakEvenHigh
        self.categories = categories
        self.laborCategories = laborCategories
        self.machineProcesses = machineProcesses
        self.units = units
        self.shortagesForHorizon = shortagesForHorizon
        self.partRollups = partRollups
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        finish = c.decodeString("finish")
        horizon = c.decodeInt("horizon", "horizon_units", default: 5)
        stockAsOf = c.decodeOptionalString("stock_as_of", "stockAsOf")
        checkedAt = c.decodeOptionalString("checked_at", "checkedAt")
        taxRate = c.decodeDouble("tax_rate", "taxRate")
        partial = c.decodeBool("partial")
        partsTotalUsd = c.decodeDouble("parts_total_usd", "partsTotalUsd", "bom_total_usd")
        bomLineCount = c.decodeInt("bom_line_count", "bomLineCount")
        unpricedLineCount = c.decodeInt("unpriced_line_count", "unpricedLineCount")
        laborMinutes = c.decodeDouble("labor_minutes", "laborMinutes")
        laborUsd = c.decodeDouble("labor_usd", "laborUsd", "labor_total_usd")
        laborRatePerHour = c.decodeDouble("labor_rate_per_hour", "laborRatePerHour")
        laborOpCount = c.decodeInt("labor_op_count", "laborOpCount")
        batchSize = c.decodeOptionalInt("batch_size", "batchSize")
        unitCostUsd = c.decodeDouble("unit_cost_usd", "unitCostUsd", "unit_total_usd")
        recoveryCostUsd = c.decodeOptionalDouble("recovery_cost_usd", "recoveryCostUsd")
        printHours = c.decodeDouble("print_hours", "printHours")
        printWallHours = c.decodeDouble("print_wall_hours", "printWallHours")
        printers = c.decodeInt("printers", default: 1)
        unitsPerYear = c.decodeInt("units_per_year", "unitsPerYear")
        turnDays = c.decodeDouble("turn_days", "turnDays")
        investmentTotalUsd = c.decodeOptionalDouble("investment_total_usd", "investmentTotalUsd")
        investmentRows = c.decodeArray("investment_rows", "investmentRows", "investments", as: InvestmentRow.self)
        salePriceUsd = c.decodeDouble("sale_price_usd", "salePriceUsd", "target_price_usd")
        contributionUsd = c.decodeDouble("contribution_usd", "contributionUsd")
        breakEvenLow = c.decodeOptionalInt("break_even_low", "breakEvenLow")
        breakEvenHigh = c.decodeOptionalInt("break_even_high", "breakEvenHigh")
        categories = c.decodeArray("categories", as: CostCategory.self)
        laborCategories = c.decodeArray("labor_categories", "laborCategories", "labor", as: LaborCategory.self)
        machineProcesses = c.decodeArray("machine_processes", "machineProcesses", "machines", as: MachineProcess.self)
        units = c.decodeArray("units", "forecast", as: UnitForecastPoint.self)
        shortagesForHorizon = c.decodeArray("shortages_for_horizon", "shortagesForHorizon", "shortages", as: ShortageRow.self)
        partRollups = c.decodeArray("part_rollups", "partRollups", "part_rollup", as: PartRollupRow.self)
    }
}

// MARK: - Build Plan

public struct BuildMaterialRow: Identifiable, Codable, Hashable, Sendable {
    public var materialId: String
    public var description: String
    public var kind: String
    public var needed: Double
    public var fromStock: Double
    public var toMake: Double

    public var id: String { materialId }

    public init(
        materialId: String = "",
        description: String = "",
        kind: String = "",
        needed: Double = 0,
        fromStock: Double = 0,
        toMake: Double = 0
    ) {
        self.materialId = materialId
        self.description = description
        self.kind = kind
        self.needed = needed
        self.fromStock = fromStock
        self.toMake = toMake
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        materialId = c.decodeString("material_id", "materialId", "id")
        description = c.decodeString("description", "name", default: materialId)
        kind = c.decodeString("kind", "category")
        needed = c.decodeDouble("needed", "required_total")
        fromStock = c.decodeDouble("from_stock", "fromStock", "on_hand")
        toMake = c.decodeDouble("to_make", "toMake", "shortfall")
    }
}

public struct BuildResourceRow: Identifiable, Codable, Hashable, Sendable {
    public var resourceId: String
    public var name: String
    public var category: String
    public var unit: String
    public var needed: Double
    public var available: Double?
    public var incoming: Double
    public var short: Double?
    public var status: String
    public var quantityKnown: Bool
    public var estimated: Bool
    public var uses: [String]
    public var note: String
    public var href: String?

    public var id: String { resourceId.isEmpty ? name : resourceId }

    public init(
        resourceId: String = "",
        name: String = "",
        category: String = "",
        unit: String = "ea",
        needed: Double = 0,
        available: Double? = nil,
        incoming: Double = 0,
        short: Double? = nil,
        status: String = "unknown",
        quantityKnown: Bool = true,
        estimated: Bool = false,
        uses: [String] = [],
        note: String = "",
        href: String? = nil
    ) {
        self.resourceId = resourceId
        self.name = name
        self.category = category
        self.unit = unit
        self.needed = needed
        self.available = available
        self.incoming = incoming
        self.short = short
        self.status = status
        self.quantityKnown = quantityKnown
        self.estimated = estimated
        self.uses = uses
        self.note = note
        self.href = href
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        resourceId = c.decodeString("resource_id", "resourceId", "id")
        name = c.decodeString("name", default: resourceId)
        category = c.decodeString("category", "kind")
        unit = c.decodeString("unit", default: "ea")
        needed = c.decodeDouble("needed", "required")
        available = c.decodeOptionalDouble("available", "on_hand")
        incoming = c.decodeDouble("incoming", "on_order")
        short = c.decodeOptionalDouble("short", "shortfall")
        status = c.decodeString("status", default: "unknown")
        quantityKnown = c.decodeBool("quantity_known", "quantityKnown", default: true)
        estimated = c.decodeBool("estimated")
        uses = c.decodeArray("uses", as: String.self)
        note = c.decodeString("note")
        href = c.decodeOptionalString("href")
    }
}

public struct BuildGapRow: Identifiable, Codable, Hashable, Sendable {
    public var materialId: String
    public var description: String
    public var quantity: Double?
    public var reason: String

    public var id: String { "\(materialId):\(reason)" }

    public init(
        materialId: String = "",
        description: String = "",
        quantity: Double? = nil,
        reason: String = ""
    ) {
        self.materialId = materialId
        self.description = description
        self.quantity = quantity
        self.reason = reason
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        materialId = c.decodeString("material_id", "materialId", "id")
        description = c.decodeString("description", "name", default: materialId)
        quantity = c.decodeOptionalDouble("quantity", "shortfall")
        reason = c.decodeString("reason", "action_hint")
    }
}

public struct BuildPlanResponse: Codable, Hashable, Sendable {
    public var materialId: String
    public var materialName: String
    public var quantity: Int
    public var finish: String
    public var maxBuildable: Int?
    public var status: String
    public var stockSummary: String
    public var attendedMinutes: Double
    public var printHours: Double
    public var materialsRequired: [BuildMaterialRow]
    public var resourcesRequired: [BuildResourceRow]
    public var gaps: [BuildGapRow]
    public var canRecordStock: Bool

    public init(
        materialId: String = "",
        materialName: String = "",
        quantity: Int = 1,
        finish: String = "",
        maxBuildable: Int? = nil,
        status: String = "unknown",
        stockSummary: String = "",
        attendedMinutes: Double = 0,
        printHours: Double = 0,
        materialsRequired: [BuildMaterialRow] = [],
        resourcesRequired: [BuildResourceRow] = [],
        gaps: [BuildGapRow] = [],
        canRecordStock: Bool = false
    ) {
        self.materialId = materialId
        self.materialName = materialName
        self.quantity = quantity
        self.finish = finish
        self.maxBuildable = maxBuildable
        self.status = status
        self.stockSummary = stockSummary
        self.attendedMinutes = attendedMinutes
        self.printHours = printHours
        self.materialsRequired = materialsRequired
        self.resourcesRequired = resourcesRequired
        self.gaps = gaps
        self.canRecordStock = canRecordStock
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        materialId = c.decodeString("material_id", "materialId")
        materialName = c.decodeString("material_name", "materialName", default: materialId)
        quantity = c.decodeInt("quantity", default: 1)
        finish = c.decodeString("finish")
        maxBuildable = c.decodeOptionalInt("max_buildable", "maxBuildable", "can_build_now")
        status = c.decodeString("status", default: "unknown")
        stockSummary = c.decodeString("stock_summary", "stockSummary")
        attendedMinutes = c.decodeDouble("attended_minutes", "attendedMinutes", "total_labor_minutes")
        printHours = c.decodeDouble("print_hours", "printHours")
        materialsRequired = c.decodeArray("materials_required", "materialsRequired", "materials", as: BuildMaterialRow.self)
        resourcesRequired = c.decodeArray("resources_required", "resourcesRequired", "resources", as: BuildResourceRow.self)
        gaps = c.decodeArray("gaps", as: BuildGapRow.self)
        canRecordStock = c.decodeBool("can_record_stock", "canRecordStock")
    }
}

// MARK: - Print Plates & Playback Metadata

public struct PlatePartRef: Identifiable, Codable, Hashable, Sendable {
    public var label: String
    public var material: String
    public var quantity: Int

    public var id: String { "\(material):\(label)" }

    public init(label: String = "", material: String = "", quantity: Int = 1) {
        self.label = label
        self.material = material
        self.quantity = quantity
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        label = c.decodeString("label")
        material = c.decodeString("material")
        quantity = c.decodeInt("quantity", default: 1)
    }
}

public struct RelatedPrintRef: Identifiable, Codable, Hashable, Sendable {
    public var label: String
    public var material: String?
    public var href: String?

    public var id: String { "\(label):\(material ?? href ?? "")" }

    public init(label: String = "", material: String? = nil, href: String? = nil) {
        self.label = label
        self.material = material
        self.href = href
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        label = c.decodeString("label")
        material = c.decodeOptionalString("material")
        href = c.decodeOptionalString("href")
    }
}

public struct PlateSummary: Identifiable, Codable, Hashable, Sendable {
    public var id: String
    public var label: String
    public var scope: String
    public var material: String
    public var filament: String
    public var detail: String
    public var plateIndex: Int
    public var layers: Int
    public var estimatedSeconds: Float
    public var filamentGrams: Float?
    public var thumbnailPath: String?
    public var replayPath: String?
    public var resolvedOpenPath: String?
    /// `"project_3mf" | "slice_gcode_3mf" | "stl" | "archive"`
    public var resolvedOpenKind: String?
    public var parts: [PlatePartRef]
    public var relatedPrints: [RelatedPrintRef]
    public var process: [String: String]

    public init(
        id: String = "",
        label: String = "",
        scope: String = "",
        material: String = "",
        filament: String = "",
        detail: String = "",
        plateIndex: Int = 0,
        layers: Int = 0,
        estimatedSeconds: Float = 0,
        filamentGrams: Float? = nil,
        thumbnailPath: String? = nil,
        replayPath: String? = nil,
        resolvedOpenPath: String? = nil,
        resolvedOpenKind: String? = nil,
        parts: [PlatePartRef] = [],
        relatedPrints: [RelatedPrintRef] = [],
        process: [String: String] = [:]
    ) {
        self.id = id
        self.label = label
        self.scope = scope
        self.material = material
        self.filament = filament
        self.detail = detail
        self.plateIndex = plateIndex
        self.layers = layers
        self.estimatedSeconds = estimatedSeconds
        self.filamentGrams = filamentGrams
        self.thumbnailPath = thumbnailPath
        self.replayPath = replayPath
        self.resolvedOpenPath = resolvedOpenPath
        self.resolvedOpenKind = resolvedOpenKind
        self.parts = parts
        self.relatedPrints = relatedPrints
        self.process = process
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        id = c.decodeString("id")
        label = c.decodeString("label", "title", default: id)
        scope = c.decodeString("scope")
        material = c.decodeString("material")
        filament = c.decodeString("filament")
        detail = c.decodeString("detail")
        plateIndex = c.decodeInt("plate_index", "plateIndex")
        layers = c.decodeInt("layers")
        estimatedSeconds = c.decodeFloat("estimated_seconds", "estimatedSeconds")
        filamentGrams = c.decodeOptionalFloat("filament_grams", "filamentGrams")
        thumbnailPath = c.decodeOptionalString("thumbnail_path", "thumbnailPath")
        replayPath = c.decodeOptionalString("replay_path", "replayPath")
        resolvedOpenPath = c.decodeOptionalString("resolved_open_path", "resolvedOpenPath")
        resolvedOpenKind = c.decodeOptionalString("resolved_open_kind", "resolvedOpenKind")
        parts = c.decodeArray("parts", as: PlatePartRef.self)
        relatedPrints = c.decodeArray("related_prints", "relatedPrints", as: RelatedPrintRef.self)
        process = c.decodeDict("process", as: String.self)
    }
}

public struct PrintPlaybackMetadata: Codable, Hashable, Sendable {
    public var id: String
    public var title: String
    public var sourceName: String
    public var gcodeSha256: String
    public var origin: [Float]
    public var features: [String]
    public var filamentGrams: Float?
    public var process: [String: String]
    public var resolvedProjectPath: String?
    public var resolvedSlicePath: String?
    public var resolvedStlPaths: [String]
    public var archiveDownloadUrl: String?

    public var preferredSlicerPath: String? {
        resolvedProjectPath ?? resolvedSlicePath ?? resolvedStlPaths.first
    }

    public init(
        id: String = "",
        title: String = "",
        sourceName: String = "",
        gcodeSha256: String = "",
        origin: [Float] = [0, 0, 0],
        features: [String] = [],
        filamentGrams: Float? = nil,
        process: [String: String] = [:],
        resolvedProjectPath: String? = nil,
        resolvedSlicePath: String? = nil,
        resolvedStlPaths: [String] = [],
        archiveDownloadUrl: String? = nil
    ) {
        self.id = id
        self.title = title
        self.sourceName = sourceName
        self.gcodeSha256 = gcodeSha256
        self.origin = origin
        self.features = features
        self.filamentGrams = filamentGrams
        self.process = process
        self.resolvedProjectPath = resolvedProjectPath
        self.resolvedSlicePath = resolvedSlicePath
        self.resolvedStlPaths = resolvedStlPaths
        self.archiveDownloadUrl = archiveDownloadUrl
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        id = c.decodeString("id")
        title = c.decodeString("title", default: id)
        sourceName = c.decodeString("source_name", "sourceName")
        gcodeSha256 = c.decodeString("gcode_sha256", "gcodeSha256")
        origin = c.decodeArray("origin", as: Float.self)
        features = c.decodeArray("features", as: String.self)
        filamentGrams = c.decodeOptionalFloat("filament_grams", "filamentGrams")
        process = c.decodeDict("process", as: String.self)
        resolvedProjectPath = c.decodeOptionalString("resolved_project_path", "resolvedProjectPath")
        resolvedSlicePath = c.decodeOptionalString("resolved_slice_path", "resolvedSlicePath")
        resolvedStlPaths = c.decodeArray("resolved_stl_paths", "resolvedStlPaths", as: String.self)
        archiveDownloadUrl = c.decodeOptionalString("archive_download_url", "archiveDownloadUrl")
    }
}

// MARK: - Fits & Clearances

public struct FitDimensionRow: Identifiable, Codable, Hashable, Sendable {
    public var label: String
    public var reference: String?
    public var nominalMm: Double?
    public var chosenMm: Double
    public var clearanceMm: Double?
    public var recommendedMm: Double?
    public var supported: Bool
    public var faces: Int

    public var id: String { "\(label):\(reference ?? "")" }

    public init(
        label: String = "",
        reference: String? = nil,
        nominalMm: Double? = nil,
        chosenMm: Double = 0,
        clearanceMm: Double? = nil,
        recommendedMm: Double? = nil,
        supported: Bool = true,
        faces: Int = 0
    ) {
        self.label = label
        self.reference = reference
        self.nominalMm = nominalMm
        self.chosenMm = chosenMm
        self.clearanceMm = clearanceMm
        self.recommendedMm = recommendedMm
        self.supported = supported
        self.faces = faces
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        label = c.decodeString("label")
        reference = c.decodeOptionalString("reference")
        nominalMm = c.decodeOptionalDouble("nominal_mm", "nominalMm")
        chosenMm = c.decodeDouble("chosen_mm", "chosenMm", "actual_mm")
        clearanceMm = c.decodeOptionalDouble("clearance_mm", "clearanceMm")
        recommendedMm = c.decodeOptionalDouble("recommended_mm", "recommendedMm")
        supported = c.decodeBool("supported", default: true)
        faces = c.decodeInt("faces")
    }
}

public struct FitItem: Identifiable, Codable, Hashable, Sendable {
    public var id: String
    public var title: String
    public var hostMaterial: String
    public var mateMaterial: String
    public var hostName: String
    public var mateName: String
    public var motion: String
    public var recommendedAllowanceMm: Double
    public var measuredGapMm: Double?
    public var status: String
    public var modelKey: String?
    public var hostSolid: String?
    public var mateSolid: String?
    public var dimensions: [FitDimensionRow]
    public var note: String
    /// `"clearance" | "wago" | "computed"`
    public var sourceKind: String

    public init(
        id: String = "",
        title: String = "",
        hostMaterial: String = "",
        mateMaterial: String = "",
        hostName: String = "",
        mateName: String = "",
        motion: String = "slip",
        recommendedAllowanceMm: Double = 0,
        measuredGapMm: Double? = nil,
        status: String = "pass",
        modelKey: String? = nil,
        hostSolid: String? = nil,
        mateSolid: String? = nil,
        dimensions: [FitDimensionRow] = [],
        note: String = "",
        sourceKind: String = "clearance"
    ) {
        self.id = id
        self.title = title
        self.hostMaterial = hostMaterial
        self.mateMaterial = mateMaterial
        self.hostName = hostName
        self.mateName = mateName
        self.motion = motion
        self.recommendedAllowanceMm = recommendedAllowanceMm
        self.measuredGapMm = measuredGapMm
        self.status = status
        self.modelKey = modelKey
        self.hostSolid = hostSolid
        self.mateSolid = mateSolid
        self.dimensions = dimensions
        self.note = note
        self.sourceKind = sourceKind
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        id = c.decodeString("id")
        title = c.decodeString("title", default: id)
        hostMaterial = c.decodeString("host_material", "hostMaterial", "host_material_id")
        mateMaterial = c.decodeString("mate_material", "mateMaterial", "mate_material_id")
        hostName = c.decodeString("host_name", "hostName", default: hostMaterial)
        mateName = c.decodeString("mate_name", "mateName", default: mateMaterial)
        motion = c.decodeString("motion", default: "slip")
        recommendedAllowanceMm = c.decodeDouble("recommended_allowance_mm", "recommendedAllowanceMm", "target_allowance_mm")
        measuredGapMm = c.decodeOptionalDouble("measured_gap_mm", "measuredGapMm")
        status = c.decodeString("status", default: "pass")
        modelKey = c.decodeOptionalString("model_key", "modelKey")
        hostSolid = c.decodeOptionalString("host_solid", "hostSolid")
        mateSolid = c.decodeOptionalString("mate_solid", "mateSolid")
        dimensions = c.decodeArray("dimensions", as: FitDimensionRow.self)
        note = c.decodeString("note", "notes", "summary")
        sourceKind = c.decodeString("source_kind", "sourceKind", default: "clearance")
    }
}

public struct ComputedFitResult: Codable, Hashable, Sendable {
    public var solidA: String
    public var solidB: String
    public var motion: String
    public var recommendedAllowanceMm: Double
    public var measuredGapMm: Double
    public var overlapping: Bool
    /// `"pass" | "tight" | "interference" | "loose"`
    public var status: String
    public var summary: String
    public var pointA: [Double]
    public var pointB: [Double]
    public var pullVector: [Double]
    public var pullDistanceMm: Double
    public var sampleClearancesMm: [Double]

    public init(
        solidA: String = "",
        solidB: String = "",
        motion: String = "slip",
        recommendedAllowanceMm: Double = 0,
        measuredGapMm: Double = 0,
        overlapping: Bool = false,
        status: String = "pass",
        summary: String = "",
        pointA: [Double] = [0, 0, 0],
        pointB: [Double] = [0, 0, 0],
        pullVector: [Double] = [0, 0, 1],
        pullDistanceMm: Double = 0,
        sampleClearancesMm: [Double] = []
    ) {
        self.solidA = solidA
        self.solidB = solidB
        self.motion = motion
        self.recommendedAllowanceMm = recommendedAllowanceMm
        self.measuredGapMm = measuredGapMm
        self.overlapping = overlapping
        self.status = status
        self.summary = summary
        self.pointA = pointA
        self.pointB = pointB
        self.pullVector = pullVector
        self.pullDistanceMm = pullDistanceMm
        self.sampleClearancesMm = sampleClearancesMm
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        solidA = c.decodeString("solid_a", "solidA")
        solidB = c.decodeString("solid_b", "solidB")
        motion = c.decodeString("motion", default: "slip")
        recommendedAllowanceMm = c.decodeDouble("recommended_allowance_mm", "recommendedAllowanceMm")
        measuredGapMm = c.decodeDouble("measured_gap_mm", "measuredGapMm")
        overlapping = c.decodeBool("overlapping")
        status = c.decodeString("status", default: "pass")
        summary = c.decodeString("summary")
        pointA = c.decodeArray("point_a", "pointA", as: Double.self)
        pointB = c.decodeArray("point_b", "pointB", as: Double.self)
        pullVector = c.decodeArray("pull_vector", "pullVector", as: Double.self)
        pullDistanceMm = c.decodeDouble("pull_distance_mm", "pullDistanceMm")
        sampleClearancesMm = c.decodeArray("sample_clearances_mm", "sampleClearancesMm", as: Double.self)
    }
}

// MARK: - 3D Ray Pick & Cross-Section

public struct PickRayResult: Codable, Hashable, Sendable {
    public var solid: String
    public var bodyName: String
    public var materialId: String?
    public var distanceMm: Double
    public var point: [Double]
    public var normal: [Double]
    public var triangleIndex: UInt32
    public var faceIndex: Int?
    public var faceSource: String?
    public var featureId: String?
    public var featureLabel: String?
    public var pickText: String

    public init(
        solid: String = "",
        bodyName: String = "",
        materialId: String? = nil,
        distanceMm: Double = 0,
        point: [Double] = [0, 0, 0],
        normal: [Double] = [0, 0, 1],
        triangleIndex: UInt32 = 0,
        faceIndex: Int? = nil,
        faceSource: String? = nil,
        featureId: String? = nil,
        featureLabel: String? = nil,
        pickText: String = ""
    ) {
        self.solid = solid
        self.bodyName = bodyName
        self.materialId = materialId
        self.distanceMm = distanceMm
        self.point = point
        self.normal = normal
        self.triangleIndex = triangleIndex
        self.faceIndex = faceIndex
        self.faceSource = faceSource
        self.featureId = featureId
        self.featureLabel = featureLabel
        self.pickText = pickText
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        solid = c.decodeString("solid")
        bodyName = c.decodeString("body_name", "bodyName", default: solid)
        materialId = c.decodeOptionalString("material_id", "materialId")
        distanceMm = c.decodeDouble("distance_mm", "distanceMm")
        point = c.decodeArray("point", as: Double.self)
        normal = c.decodeArray("normal", as: Double.self)
        triangleIndex = c.decodeUInt32("triangle_index", "triangleIndex")
        faceIndex = c.decodeOptionalInt("face_index", "faceIndex")
        faceSource = c.decodeOptionalString("face_source", "faceSource")
        featureId = c.decodeOptionalString("feature_id", "featureId")
        featureLabel = c.decodeOptionalString("feature_label", "featureLabel")
        pickText = c.decodeString("pick_text", "pickText")
    }
}

public struct SectionSegment: Codable, Hashable, Sendable {
    public var solid: String
    public var a: [Double]
    public var b: [Double]
    public var a3: [Double]
    public var b3: [Double]
    public var color: [Float]

    public init(
        solid: String = "",
        a: [Double] = [0, 0],
        b: [Double] = [0, 0],
        a3: [Double] = [0, 0, 0],
        b3: [Double] = [0, 0, 0],
        color: [Float] = [1, 1, 1]
    ) {
        self.solid = solid
        self.a = a
        self.b = b
        self.a3 = a3
        self.b3 = b3
        self.color = color
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        solid = c.decodeString("solid")
        a = c.decodeArray("a", as: Double.self)
        b = c.decodeArray("b", as: Double.self)
        a3 = c.decodeArray("a3", as: Double.self)
        b3 = c.decodeArray("b3", as: Double.self)
        color = c.decodeArray("color", as: Float.self)
    }
}

public struct SectionResult: Codable, Hashable, Sendable {
    public var normal: [Double]
    public var offsetMm: Double
    public var origin: [Double]
    public var uAxis: [Double]
    public var vAxis: [Double]
    public var min2d: [Double]
    public var max2d: [Double]
    public var solidsCut: [String]
    public var segments: [SectionSegment]

    public init(
        normal: [Double] = [0, 0, 1],
        offsetMm: Double = 0,
        origin: [Double] = [0, 0, 0],
        uAxis: [Double] = [1, 0, 0],
        vAxis: [Double] = [0, 1, 0],
        min2d: [Double] = [0, 0],
        max2d: [Double] = [0, 0],
        solidsCut: [String] = [],
        segments: [SectionSegment] = []
    ) {
        self.normal = normal
        self.offsetMm = offsetMm
        self.origin = origin
        self.uAxis = uAxis
        self.vAxis = vAxis
        self.min2d = min2d
        self.max2d = max2d
        self.solidsCut = solidsCut
        self.segments = segments
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        normal = c.decodeArray("normal", as: Double.self)
        offsetMm = c.decodeDouble("offset_mm", "offsetMm")
        origin = c.decodeArray("origin", as: Double.self)
        uAxis = c.decodeArray("u_axis", "uAxis", as: Double.self)
        vAxis = c.decodeArray("v_axis", "vAxis", as: Double.self)
        min2d = c.decodeArray("min_2d", "min2d", as: Double.self)
        max2d = c.decodeArray("max_2d", "max2d", as: Double.self)
        solidsCut = c.decodeArray("solids_cut", "solidsCut", as: String.self)
        segments = c.decodeArray("segments", as: SectionSegment.self)
    }
}

// MARK: - Search & Checks

public struct SearchHit: Identifiable, Codable, Hashable, Sendable {
    public var uid: String
    public var itemType: String
    public var category: String
    public var badge: String
    public var title: String
    public var subtitle: String
    public var score: Double
    public var materialId: String?
    public var modelKey: String?
    public var targetId: String?
    public var view: String?
    public var thumbPath: String?

    public var id: String { uid.isEmpty ? "\(itemType):\(title)" : uid }

    public init(
        uid: String = "",
        itemType: String = "",
        category: String = "",
        badge: String = "",
        title: String = "",
        subtitle: String = "",
        score: Double = 0,
        materialId: String? = nil,
        modelKey: String? = nil,
        targetId: String? = nil,
        view: String? = nil,
        thumbPath: String? = nil
    ) {
        self.uid = uid
        self.itemType = itemType
        self.category = category
        self.badge = badge
        self.title = title
        self.subtitle = subtitle
        self.score = score
        self.materialId = materialId
        self.modelKey = modelKey
        self.targetId = targetId
        self.view = view
        self.thumbPath = thumbPath
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        uid = c.decodeString("uid", "id")
        itemType = c.decodeString("item_type", "itemType", "kind")
        category = c.decodeString("category")
        badge = c.decodeString("badge", default: itemType.uppercased())
        title = c.decodeString("title")
        subtitle = c.decodeString("subtitle", "snippet")
        score = c.decodeDouble("score")
        materialId = c.decodeOptionalString("material_id", "materialId")
        modelKey = c.decodeOptionalString("model_key", "modelKey")
        targetId = c.decodeOptionalString("target_id", "targetId", "plate_id", "fit_id", "change_id", "guide_path")
        view = c.decodeOptionalString("view")
        thumbPath = c.decodeOptionalString("thumb_path", "thumbPath", "thumbnail_path")
    }
}

public struct SearchResponse: Codable, Hashable, Sendable {
    public var query: String
    public var total: Int
    public var hits: [SearchHit]

    public init(query: String = "", total: Int = 0, hits: [SearchHit] = []) {
        self.query = query
        self.total = total
        self.hits = hits
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        query = c.decodeString("query")
        hits = c.decodeArray("hits", as: SearchHit.self)
        total = c.decodeInt("total", default: hits.count)
    }
}

public struct CheckFinding: Identifiable, Codable, Hashable, Sendable {
    public var id: String
    /// `"pass" | "warn" | "fail"`
    public var severity: String
    public var category: String
    public var title: String
    public var detail: String
    public var materialId: String?
    public var targetId: String?

    public init(
        id: String = "",
        severity: String = "pass",
        category: String = "",
        title: String = "",
        detail: String = "",
        materialId: String? = nil,
        targetId: String? = nil
    ) {
        self.id = id
        self.severity = severity
        self.category = category
        self.title = title
        self.detail = detail
        self.materialId = materialId
        self.targetId = targetId
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        id = c.decodeString("id", "code")
        severity = c.decodeString("severity", default: "pass")
        category = c.decodeString("category")
        title = c.decodeString("title", default: id)
        detail = c.decodeString("detail", "message")
        materialId = c.decodeOptionalString("material_id", "materialId")
        targetId = c.decodeOptionalString("target_id", "targetId")
    }
}

public struct ChecksReport: Codable, Hashable, Sendable {
    public var passed: Int
    public var warnings: Int
    public var failures: Int
    public var checks: [CheckFinding]

    public var allPassed: Bool { failures == 0 }
    public var findings: [CheckFinding] { checks }

    public init(passed: Int = 0, warnings: Int = 0, failures: Int = 0, checks: [CheckFinding] = []) {
        self.passed = passed
        self.warnings = warnings
        self.failures = failures
        self.checks = checks
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        checks = c.decodeArray("checks", "findings", as: CheckFinding.self)
        passed = c.decodeInt("passed", default: checks.filter { $0.severity == "pass" }.count)
        warnings = c.decodeInt("warnings", "warnings_count", default: checks.filter { $0.severity == "warn" || $0.severity == "warning" }.count)
        failures = c.decodeInt("failures", "errors_count", default: checks.filter { $0.severity == "fail" || $0.severity == "error" }.count)
    }
}

// MARK: - Stock Events

public struct StockCompletionOutput: Codable, Hashable, Sendable {
    public var material: String
    public var quantity: UInt32
    public var finish: String?

    public init(material: String, quantity: UInt32, finish: String? = nil) {
        self.material = material
        self.quantity = quantity
        self.finish = finish
    }
}

public struct StockCompletionInput: Codable, Hashable, Sendable {
    public var resource: String?
    public var material: String?
    public var finish: String?
    public var quantity: Double
    public var unit: String?
    public var estimated: Bool

    public init(
        resource: String? = nil,
        material: String? = nil,
        finish: String? = nil,
        quantity: Double,
        unit: String? = nil,
        estimated: Bool = false
    ) {
        self.resource = resource
        self.material = material
        self.finish = finish
        self.quantity = quantity
        self.unit = unit
        self.estimated = estimated
    }
}

public struct StockEventInput: Codable, Hashable, Sendable {
    public var id: String?
    /// `"receipt" | "count" | "completion"`
    public var kind: String
    public var resource: String?
    public var material: String?
    public var finish: String?
    public var quantity: Double?
    public var incoming: Double?
    public var reserved: Double?
    public var estimated: Bool?
    public var occurredAt: String?
    public var note: String?
    public var output: StockCompletionOutput?
    public var inputs: [StockCompletionInput]?
    public var attendedMinutes: Double?
    public var sources: [JSONValue]?

    enum CodingKeys: String, CodingKey {
        case id, kind, resource, material, finish, quantity, incoming, reserved, estimated
        case occurredAt = "occurred_at"
        case note, output, inputs
        case attendedMinutes = "attended_minutes"
        case sources
    }

    public init(
        id: String? = nil,
        kind: String,
        resource: String? = nil,
        material: String? = nil,
        finish: String? = nil,
        quantity: Double? = nil,
        incoming: Double? = nil,
        reserved: Double? = nil,
        estimated: Bool? = nil,
        occurredAt: String? = nil,
        note: String? = nil,
        output: StockCompletionOutput? = nil,
        inputs: [StockCompletionInput]? = nil,
        attendedMinutes: Double? = nil,
        sources: [JSONValue]? = nil
    ) {
        self.id = id
        self.kind = kind
        self.resource = resource
        self.material = material
        self.finish = finish
        self.quantity = quantity
        self.incoming = incoming
        self.reserved = reserved
        self.estimated = estimated
        self.occurredAt = occurredAt
        self.note = note
        self.output = output
        self.inputs = inputs
        self.attendedMinutes = attendedMinutes
        self.sources = sources
    }
}

public struct StockEventResult: Codable, Hashable, Sendable {
    public var eventId: String
    public var kind: String
    public var duplicate: Bool
    public var recordedAt: String
    public var stockPath: String
    public var summary: String

    public init(
        eventId: String = "",
        kind: String = "",
        duplicate: Bool = false,
        recordedAt: String = "",
        stockPath: String = "",
        summary: String = ""
    ) {
        self.eventId = eventId
        self.kind = kind
        self.duplicate = duplicate
        self.recordedAt = recordedAt
        self.stockPath = stockPath
        self.summary = summary
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        eventId = c.decodeString("event_id", "eventId", "id")
        kind = c.decodeString("kind")
        duplicate = c.decodeBool("duplicate")
        recordedAt = c.decodeString("recorded_at", "recordedAt")
        stockPath = c.decodeString("stock_path", "stockPath")
        summary = c.decodeString("summary", "message")
    }
}

// MARK: - Embedded MCP Server & Agent UI Events

public struct McpActivityItem: Identifiable, Codable, Hashable, Sendable {
    public var id: String
    public var timestamp: String
    public var tool: String
    public var summary: String
    public var status: String
    public var durationMs: Int?
    public var client: String?

    public init(
        id: String = UUID().uuidString,
        timestamp: String = "",
        tool: String = "",
        summary: String = "",
        status: String = "ok",
        durationMs: Int? = nil,
        client: String? = nil
    ) {
        self.id = id
        self.timestamp = timestamp
        self.tool = tool
        self.summary = summary
        self.status = status
        self.durationMs = durationMs
        self.client = client
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        id = c.decodeString("id", default: UUID().uuidString)
        timestamp = c.decodeString("timestamp", "at", "time")
        tool = c.decodeString("tool", "method", "name")
        summary = c.decodeString("summary", "detail", "message")
        status = c.decodeString("status", default: "ok")
        durationMs = c.decodeOptionalInt("duration_ms", "durationMs")
        client = c.decodeOptionalString("client", "client_name")
    }
}

public struct McpStatus: Codable, Hashable, Sendable {
    public var running: Bool
    public var host: String
    public var port: UInt16
    public var endpointUrl: String
    public var connectCommand: String
    public var connectedClients: Int
    public var requestCount: Int
    public var tools: [String]
    public var recentActivity: [McpActivityItem]
    public var lastError: String?

    public init(
        running: Bool = false,
        host: String = "127.0.0.1",
        port: UInt16 = 0,
        endpointUrl: String = "",
        connectCommand: String = "",
        connectedClients: Int = 0,
        requestCount: Int = 0,
        tools: [String] = [],
        recentActivity: [McpActivityItem] = [],
        lastError: String? = nil
    ) {
        self.running = running
        self.host = host
        self.port = port
        self.endpointUrl = endpointUrl.isEmpty && port > 0 ? "http://\(host):\(port)/mcp" : endpointUrl
        self.connectCommand = connectCommand.isEmpty && port > 0
            ? "claude mcp add --transport http bomcad http://\(host):\(port)/mcp"
            : connectCommand
        self.connectedClients = connectedClients
        self.requestCount = requestCount
        self.tools = tools
        self.recentActivity = recentActivity
        self.lastError = lastError
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        running = c.decodeBool("running", "active", "started")
        host = c.decodeString("host", "bind_host", default: "127.0.0.1")
        port = c.decodeUInt16("port")
        let fallbackUrl = port > 0 ? "http://\(host):\(port)/mcp" : ""
        endpointUrl = c.decodeString("endpoint_url", "endpointUrl", "url", "endpoint", default: fallbackUrl)
        let fallbackCmd = endpointUrl.isEmpty ? "" : "claude mcp add --transport http bomcad \(endpointUrl)"
        connectCommand = c.decodeString("connect_command", "connectCommand", "claude_command", default: fallbackCmd)
        connectedClients = c.decodeInt("connected_clients", "connectedClients", "clients")
        requestCount = c.decodeInt("request_count", "requestCount", "requests")
        tools = c.decodeArray("tools", as: String.self)
        recentActivity = c.decodeArray("recent_activity", "recentActivity", "activity", as: McpActivityItem.self)
        lastError = c.decodeOptionalString("last_error", "lastError", "error")
    }
}

public struct AgentUiEvent: Identifiable, Codable, Hashable, Sendable {
    public var id: UUID
    public var kind: String
    public var place: String?
    public var materialId: String?
    public var modelKey: String?
    public var subMode: String?
    public var plateId: String?
    public var fitId: String?
    public var hostSolid: String?
    public var mateSolid: String?
    public var solidName: String?
    public var changeId: String?
    public var guidePath: String?
    public var deepLink: String?
    public var message: String?
    public var tool: String?
    public var timestamp: String?
    public var layer: Int?
    public var cameraPreset: String?
    public var sectionNormal: [Double]?
    public var sectionOffsetMm: Double?

    public init(
        id: UUID = UUID(),
        kind: String = "",
        place: String? = nil,
        materialId: String? = nil,
        modelKey: String? = nil,
        subMode: String? = nil,
        plateId: String? = nil,
        fitId: String? = nil,
        hostSolid: String? = nil,
        mateSolid: String? = nil,
        solidName: String? = nil,
        changeId: String? = nil,
        guidePath: String? = nil,
        deepLink: String? = nil,
        message: String? = nil,
        tool: String? = nil,
        timestamp: String? = nil,
        layer: Int? = nil,
        cameraPreset: String? = nil,
        sectionNormal: [Double]? = nil,
        sectionOffsetMm: Double? = nil
    ) {
        self.id = id
        self.kind = kind
        self.place = place
        self.materialId = materialId
        self.modelKey = modelKey
        self.subMode = subMode
        self.plateId = plateId
        self.fitId = fitId
        self.hostSolid = hostSolid
        self.mateSolid = mateSolid
        self.solidName = solidName
        self.changeId = changeId
        self.guidePath = guidePath
        self.deepLink = deepLink
        self.message = message
        self.tool = tool
        self.timestamp = timestamp
        self.layer = layer
        self.cameraPreset = cameraPreset
        self.sectionNormal = sectionNormal
        self.sectionOffsetMm = sectionOffsetMm
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        id = UUID()
        kind = c.decodeString("kind", "type", "event", "action")
        place = c.decodeOptionalString("place")
        materialId = c.decodeOptionalString("material_id", "materialId", "part")
        modelKey = c.decodeOptionalString("model_key", "modelKey", "model")
        subMode = c.decodeOptionalString("sub_mode", "subMode", "view")
        plateId = c.decodeOptionalString("plate_id", "plateId", "plate")
        fitId = c.decodeOptionalString("fit_id", "fitId", "fit")
        hostSolid = c.decodeOptionalString("host_solid", "hostSolid", "host")
        mateSolid = c.decodeOptionalString("mate_solid", "mateSolid", "mate")
        solidName = c.decodeOptionalString("solid_name", "solidName", "solid")
        changeId = c.decodeOptionalString("change_id", "changeId", "change")
        guidePath = c.decodeOptionalString("guide_path", "guidePath", "guide")
        deepLink = c.decodeOptionalString("deep_link", "deepLink", "url")
        message = c.decodeOptionalString("message", "summary", "detail")
        tool = c.decodeOptionalString("tool")
        timestamp = c.decodeOptionalString("timestamp", "at")
        layer = c.decodeOptionalInt("layer")
        cameraPreset = c.decodeOptionalString("camera_preset", "cameraPreset", "camera")
        let normal = c.decodeArray("section_normal", "sectionNormal", as: Double.self)
        sectionNormal = normal.isEmpty ? nil : normal
        sectionOffsetMm = c.decodeOptionalDouble("section_offset_mm", "sectionOffsetMm")
    }
}

// MARK: - Browser-Style Workspace Tabs

public enum WorkspaceTabKind: Codable, Hashable, Sendable {
    case part3D(materialId: String, modelKey: String)
    case printPlate(plateId: String, materialId: String?)
    case fitPair(fitId: String?, modelKey: String, hostSolid: String, mateSolid: String)
    case change(changeId: String)
    case guide(guidePath: String)

    public var dedupKey: String {
        switch self {
        case .part3D(let materialId, let modelKey):
            return "part3D::\(materialId)::\(modelKey)"
        case .printPlate(let plateId, _):
            return "printPlate::\(plateId)"
        case .fitPair(let fitId, let modelKey, let hostSolid, let mateSolid):
            if let fitId, !fitId.isEmpty {
                return "fitPair::\(fitId)"
            }
            return "fitPair::\(modelKey)::\(hostSolid)::\(mateSolid)"
        case .change(let changeId):
            return "change::\(changeId)"
        case .guide(let guidePath):
            return "guide::\(guidePath)"
        }
    }

    public var systemImage: String {
        switch self {
        case .part3D: return "cube"
        case .printPlate: return "printer"
        case .fitPair: return "ruler"
        case .change: return "arrow.left.arrow.right.square"
        case .guide: return "doc.richtext"
        }
    }

    public var materialId: String? {
        switch self {
        case .part3D(let materialId, _): return materialId.isEmpty ? nil : materialId
        case .printPlate(_, let materialId): return materialId
        case .fitPair, .change, .guide: return nil
        }
    }

    public var modelKey: String? {
        switch self {
        case .part3D(_, let modelKey): return modelKey.isEmpty ? nil : modelKey
        case .fitPair(_, let modelKey, _, _): return modelKey.isEmpty ? nil : modelKey
        case .printPlate, .change, .guide: return nil
        }
    }
}

public struct WorkspaceTab: Identifiable, Codable, Hashable, Sendable {
    public var id: UUID
    public var title: String
    public var subtitle: String?
    public var kind: WorkspaceTabKind
    public var thumbnailPath: String?
    public var subMode: PartSubMode
    public var arrivalFlashId: UUID?

    public var dedupKey: String { kind.dedupKey }
    public var systemImage: String {
        switch kind {
        case .part3D: return subMode.systemImage
        default: return kind.systemImage
        }
    }

    public init(
        id: UUID = UUID(),
        title: String,
        subtitle: String? = nil,
        kind: WorkspaceTabKind,
        thumbnailPath: String? = nil,
        subMode: PartSubMode = .view3D,
        arrivalFlashId: UUID? = nil
    ) {
        self.id = id
        self.title = title
        self.subtitle = subtitle
        self.kind = kind
        self.thumbnailPath = thumbnailPath
        self.subMode = subMode
        self.arrivalFlashId = arrivalFlashId
    }
}

// MARK: - Recent Projects

public struct RecentProjectEntry: Identifiable, Codable, Hashable, Sendable {
    public var path: String
    public var name: String
    public var bookmarkData: Data?
    public var lastOpenedAt: Date

    public var id: String { path }

    public init(path: String, name: String, bookmarkData: Data? = nil, lastOpenedAt: Date = Date()) {
        self.path = path
        self.name = name
        self.bookmarkData = bookmarkData
        self.lastOpenedAt = lastOpenedAt
    }
}
