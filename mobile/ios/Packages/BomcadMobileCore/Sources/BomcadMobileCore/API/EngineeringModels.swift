import Foundation

/// Live response payload of `GET /api/engineering`:
/// `{ ok: true, data: { project, roots, parts: [{ id, name, kind, description, unit, model_url, solids, scene_solids, fits, bom, print }] } }`
public struct EngineeringManifest: Equatable, Sendable, Codable {
    public let project: String
    public let roots: [String]
    public let parts: [EngineeringPart]

    public init(project: String, roots: [String], parts: [EngineeringPart]) {
        self.project = project
        self.roots = roots
        self.parts = parts
    }

    public func part(id: String?) -> EngineeringPart? {
        guard let id, !id.isEmpty else { return nil }
        return parts.first { $0.id == id }
    }

    /// Mirrors `selectPart()` from `web/app` / Engineering views.
    public func preferredPart(requestedID: String? = nil) -> EngineeringPart? {
        if let requestedID, !requestedID.isEmpty {
            return part(id: requestedID)
        }
        let byID = Dictionary(uniqueKeysWithValues: parts.map { ($0.id, $0) })
        if let rootWithModel = roots.compactMap({ byID[$0] }).first(where: { $0.hasModel }) {
            return rootWithModel
        }
        if let anyWithModel = parts.first(where: { $0.hasModel }) {
            return anyWithModel
        }
        if let firstRoot = roots.first.flatMap({ byID[$0] }) {
            return firstRoot
        }
        return parts.first
    }

    /// Returns all parent assemblies whose BOM directly references `partID`.
    public func parents(using partID: String) -> [EngineeringPart] {
        parts.filter { parent in
            parent.bom.contains { $0.part == partID }
        }
    }

    /// Parts that have a bill of materials (eligible for Materials / Build Planning).
    public var plannableAssemblies: [EngineeringPart] {
        parts.filter { !$0.bom.isEmpty }
    }
}

public struct EngineeringPart: Identifiable, Equatable, Hashable, Sendable, Codable {
    public let id: String
    public let name: String
    public let kind: String
    public let description: String?
    public let unit: String?
    public let modelURL: String?
    public let solids: [String]
    public let sceneSolids: [String]
    public let fits: [NamedFitSpec]
    public let bom: [EngineeringBOMRow]
    public let print: Bool

    public init(
        id: String,
        name: String,
        kind: String,
        description: String? = nil,
        unit: String? = nil,
        modelURL: String? = nil,
        solids: [String] = [],
        sceneSolids: [String] = [],
        fits: [NamedFitSpec] = [],
        bom: [EngineeringBOMRow] = [],
        print: Bool = false
    ) {
        self.id = id
        self.name = name
        self.kind = kind
        self.description = description
        self.unit = unit
        self.modelURL = modelURL
        self.solids = solids
        self.sceneSolids = sceneSolids
        self.fits = fits
        self.bom = bom
        self.print = print
    }

    public var displayName: String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? id : trimmed
    }

    public var kindTitle: String {
        let lower = kind.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        switch lower {
        case "made": return "Made"
        case "bought": return "Bought"
        case "assembly": return "Assembly"
        case "tool": return "Tool"
        default: return lower.isEmpty ? "Part" : lower.capitalized
        }
    }

    public var hasModel: Bool {
        guard let modelURL else { return false }
        return !modelURL.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    public var isAssembly: Bool {
        !bom.isEmpty || kind.lowercased() == "assembly"
    }

    public var canMeasureFit: Bool {
        hasModel && sceneSolids.count > 1
    }

    public func defaultFitPair(requestedA: String? = nil, requestedB: String? = nil) -> (String, String)? {
        guard sceneSolids.count > 1 else { return nil }
        if let a = requestedA, let b = requestedB,
           a != b, sceneSolids.contains(a), sceneSolids.contains(b)
        {
            return (a, b)
        }
        let validFits = fits.filter { $0.a != $0.b && sceneSolids.contains($0.a) && sceneSolids.contains($0.b) }
        if let configured = validFits.first(where: { solids.contains($0.a) || solids.contains($0.b) }) {
            return (configured.a, configured.b)
        }
        if let firstConfigured = validFits.first {
            return (firstConfigured.a, firstConfigured.b)
        }
        let a = solids.first ?? sceneSolids[0]
        guard let b = sceneSolids.first(where: { $0 != a }) else { return nil }
        return (a, b)
    }

    enum CodingKeys: String, CodingKey {
        case id, name, kind, description, unit
        case modelURL = "model_url"
        case solids
        case sceneSolids = "scene_solids"
        case fits, bom, print
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = (try? c.decode(String.self, forKey: .name)) ?? id
        kind = (try? c.decode(String.self, forKey: .kind)) ?? "part"
        description = try? c.decodeIfPresent(String.self, forKey: .description)
        unit = try? c.decodeIfPresent(String.self, forKey: .unit)
        modelURL = try? c.decodeIfPresent(String.self, forKey: .modelURL)
        solids = (try? c.decode([String].self, forKey: .solids)) ?? []
        sceneSolids = (try? c.decode([String].self, forKey: .sceneSolids)) ?? []
        fits = (try? c.decode([NamedFitSpec].self, forKey: .fits)) ?? []
        bom = (try? c.decode([EngineeringBOMRow].self, forKey: .bom)) ?? []
        print = (try? c.decode(Bool.self, forKey: .print)) ?? false
    }
}

public struct NamedFitSpec: Identifiable, Equatable, Hashable, Sendable, Codable {
    public var id: String { "\(name)::\(a)::\(b)" }
    public let name: String
    public let a: String
    public let b: String

    public init(name: String, a: String, b: String) {
        self.name = name
        self.a = a
        self.b = b
    }
}

public struct EngineeringBOMRow: Identifiable, Equatable, Hashable, Sendable, Codable {
    public var id: String { "\(part)::\(quantity)::\(unit ?? "")" }
    public let part: String
    public let quantity: Double
    public let unit: String?
    public let solids: [String]

    public init(part: String, quantity: Double, unit: String? = nil, solids: [String] = []) {
        self.part = part
        self.quantity = quantity
        self.unit = unit
        self.solids = solids
    }

    enum CodingKeys: String, CodingKey {
        case part, quantity, unit, solids
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        part = try c.decode(String.self, forKey: .part)
        quantity = try c.decode(Double.self, forKey: .quantity)
        unit = try? c.decodeIfPresent(String.self, forKey: .unit)
        solids = (try? c.decode([String].self, forKey: .solids)) ?? []
    }
}

/// Live response payload of `GET /api/engineering/fit?part=...&a=...&b=...`.
public struct EngineeringFitResult: Equatable, Sendable, Codable {
    public let part: String
    public let a: String
    public let b: String
    public let gapMM: Double?
    public let surfaceDistanceMM: Double
    public let intersectionVolumeMM3: Double
    public let pointA: [Double]?
    public let pointB: [Double]?
    public let surfaceOnly: Bool

    public enum Classification: Equatable, Sendable {
        case surfaceOnly
        case interference
        case contact
        case clearance
    }

    public var classification: Classification {
        if surfaceOnly || gapMM == nil { return .surfaceOnly }
        if intersectionVolumeMM3 > 0 { return .interference }
        if gapMM == 0 { return .contact }
        return .clearance
    }

    public var readingTitle: String {
        switch classification {
        case .surfaceOnly: return "Surface distance"
        case .interference: return "Intersection"
        case .contact: return "Contact"
        case .clearance: return "Clearance"
        }
    }

    public var formattedValue: String {
        switch classification {
        case .surfaceOnly:
            return String(format: "%.2f mm", surfaceDistanceMM)
        case .interference:
            return String(format: "%.2f mm³", intersectionVolumeMM3)
        case .contact, .clearance:
            return String(format: "%.2f mm", gapMM ?? surfaceDistanceMM)
        }
    }

    public var detailNote: String? {
        switch classification {
        case .surfaceOnly:
            return "Surface measurement only. A solid clearance could not be established."
        case .interference:
            return "These bodies overlap."
        case .contact, .clearance:
            return nil
        }
    }

    enum CodingKeys: String, CodingKey {
        case part, a, b
        case gapMM = "gap_mm"
        case surfaceDistanceMM = "surface_distance_mm"
        case intersectionVolumeMM3 = "intersection_volume_mm3"
        case pointA = "point_a"
        case pointB = "point_b"
        case surfaceOnly = "surface_only"
    }
}

/// Live response payload of `GET /api/engineering/print?part=...&layer=...`.
public struct EngineeringPrintLayer: Equatable, Sendable, Codable {
    public let part: String
    public let layer: Int
    public let layers: Int
    public let zMM: Double
    public let seconds: Double
    /// Each segment is `[x1, y1, x2, y2]` in millimeters on the build plate.
    public let segments: [[Double]]

    public struct Bounds: Equatable, Sendable {
        public let minX: Double
        public let minY: Double
        public let maxX: Double
        public let maxY: Double

        public var width: Double { max(0.001, maxX - minX) }
        public var height: Double { max(0.001, maxY - minY) }
    }

    public func computedBounds(expanding existing: Bounds? = nil) -> Bounds? {
        var minX = existing?.minX ?? Double.infinity
        var minY = existing?.minY ?? Double.infinity
        var maxX = existing?.maxX ?? -Double.infinity
        var maxY = existing?.maxY ?? -Double.infinity
        var found = existing != nil

        for seg in segments where seg.count == 4 {
            let x1 = seg[0], y1 = seg[1], x2 = seg[2], y2 = seg[3]
            guard x1.isFinite, y1.isFinite, x2.isFinite, y2.isFinite else { continue }
            minX = min(minX, x1, x2)
            minY = min(minY, y1, y2)
            maxX = max(maxX, x1, x2)
            maxY = max(maxY, y1, y2)
            found = true
        }
        guard found else { return nil }
        return Bounds(minX: minX, minY: minY, maxX: maxX, maxY: maxY)
    }

    enum CodingKeys: String, CodingKey {
        case part, layer, layers
        case zMM = "z_mm"
        case seconds, segments
    }
}

/// Live response payload of `GET /api/engineering/materials?part=...&quantity=...`.
public struct EngineeringMaterialsPlan: Equatable, Sendable, Codable {
    public let part: String
    public let quantity: Int
    public let rows: [EngineeringMaterialRow]
    public let buildable: Int?
    public let currency: String?
    public let cost: Double?
    public let knownCost: Double?
    public let unpriced: Int

    public var hasStockData: Bool {
        buildable != nil || rows.contains { $0.available != nil || $0.onOrder != nil }
    }

    public var shortageCount: Int {
        rows.filter { ($0.shortage ?? 0) > 0 }.count
    }

    public var unknownBalanceCount: Int {
        rows.filter { $0.netNeed > 0 && $0.available == nil }.count
    }

    enum CodingKeys: String, CodingKey {
        case part, quantity, rows, buildable, currency, cost
        case knownCost = "known_cost"
        case unpriced
    }
}

public struct EngineeringMaterialRow: Identifiable, Equatable, Hashable, Sendable, Codable {
    public var id: String { part }
    public let part: String
    public let name: String
    public let kind: String
    public let assembly: Bool
    public let unit: String?
    public let need: Double
    public let netNeed: Double
    public let available: Double?
    public let onOrder: Double?
    public let shortage: Double?
    public let estimated: Bool
    public let unitCost: Double?
    public let cost: Double?
    public let supplier: String?
    public let leadDays: Double?

    public var groupTitle: String {
        switch kind.lowercased() {
        case "made": return "Make"
        case "bought": return "Buy"
        case "tool": return "Tools"
        default: return (assembly || kind.lowercased() == "assembly") ? "Assemblies" : "Other"
        }
    }

    enum CodingKeys: String, CodingKey {
        case part, name, kind, assembly, unit, need
        case netNeed = "net_need"
        case available
        case onOrder = "on_order"
        case shortage, estimated
        case unitCost = "unit_cost"
        case cost, supplier
        case leadDays = "lead_days"
    }
}
