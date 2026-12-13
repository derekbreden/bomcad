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

    /// Mirrors `selectPart()` from `web/erp/views/engineering.js`.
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

    /// Mirrors `fitPair()` from `web/erp/views/engineering.js`.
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

// MARK: - Engineering Agent Revision Requests (`/api/engineering/revisions`)

/// Explicit human operator roles accepted by `GET` / `POST /api/engineering/revisions`
/// on header-mode servers. Never includes `agent` (local agents use `bomcad-revisions` CLI only).
public enum RevisionOperatorRole: String, CaseIterable, Identifiable, Equatable, Hashable, Sendable, Codable {
    case engineer
    case admin

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .engineer: return "Engineer"
        case .admin: return "Admin"
        }
    }
}

public enum RevisionRequestStatus: String, CaseIterable, Identifiable, Equatable, Hashable, Sendable, Codable {
    case pending
    case proposed
    case approved
    case rejected
    case withdrawn

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .pending: return "Pending"
        case .proposed: return "Proposed"
        case .approved: return "Approved"
        case .rejected: return "Rejected"
        case .withdrawn: return "Withdrawn"
        }
    }
}

public struct EngineeringRevisionPartSummary: Equatable, Hashable, Sendable, Codable {
    public let id: String
    public let name: String
    public let kind: String

    public init(id: String, name: String, kind: String) {
        self.id = id
        self.name = name
        self.kind = kind
    }
}

public struct EngineeringRevisionCounts: Equatable, Hashable, Sendable, Codable {
    public let total: Int
    public let pending: Int
    public let proposed: Int
    public let approved: Int
    public let rejected: Int
    public let withdrawn: Int

    public init(
        total: Int = 0,
        pending: Int = 0,
        proposed: Int = 0,
        approved: Int = 0,
        rejected: Int = 0,
        withdrawn: Int = 0
    ) {
        self.total = total
        self.pending = pending
        self.proposed = proposed
        self.approved = approved
        self.rejected = rejected
        self.withdrawn = withdrawn
    }
}

public struct EngineeringRevisionFitPair: Identifiable, Equatable, Hashable, Sendable, Codable {
    public var id: String { "\(a)::\(b)" }
    public let a: String
    public let b: String
    public let gapMM: Double?
    public let state: String?

    public init(a: String, b: String, gapMM: Double? = nil, state: String? = nil) {
        self.a = a
        self.b = b
        self.gapMM = gapMM
        self.state = state
    }

    enum CodingKeys: String, CodingKey {
        case a, b
        case gapMM = "gap_mm"
        case state
    }
}

public struct EngineeringRevisionFitEvidence: Equatable, Hashable, Sendable, Codable {
    public let status: String
    public let summary: String
    public let minClearanceMM: Double?
    public let targetRangeMM: String?
    public let interferenceMM3: Double?
    public let pairs: [EngineeringRevisionFitPair]

    public init(
        status: String,
        summary: String,
        minClearanceMM: Double? = nil,
        targetRangeMM: String? = nil,
        interferenceMM3: Double? = nil,
        pairs: [EngineeringRevisionFitPair] = []
    ) {
        self.status = status
        self.summary = summary
        self.minClearanceMM = minClearanceMM
        self.targetRangeMM = targetRangeMM
        self.interferenceMM3 = interferenceMM3
        self.pairs = pairs
    }

    enum CodingKeys: String, CodingKey {
        case status, summary
        case minClearanceMM = "min_clearance_mm"
        case targetRangeMM = "target_range_mm"
        case interferenceMM3 = "interference_mm3"
        case pairs
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        status = try c.decode(String.self, forKey: .status)
        summary = (try? c.decode(String.self, forKey: .summary)) ?? ""
        minClearanceMM = try c.decodeIfPresent(Double.self, forKey: .minClearanceMM)
        targetRangeMM = try c.decodeIfPresent(String.self, forKey: .targetRangeMM)
        interferenceMM3 = try c.decodeIfPresent(Double.self, forKey: .interferenceMM3)
        pairs = (try? c.decode([EngineeringRevisionFitPair].self, forKey: .pairs)) ?? []
    }
}

public struct EngineeringRevisionSliceEvidence: Equatable, Hashable, Sendable, Codable {
    public let status: String
    public let summary: String
    public let printer: String?
    public let material: String?
    public let layers: Int?
    public let printTimeMinutes: Double?
    public let filamentGrams: Double?
    public let sliceFresh: Bool?

    public init(
        status: String,
        summary: String,
        printer: String? = nil,
        material: String? = nil,
        layers: Int? = nil,
        printTimeMinutes: Double? = nil,
        filamentGrams: Double? = nil,
        sliceFresh: Bool? = nil
    ) {
        self.status = status
        self.summary = summary
        self.printer = printer
        self.material = material
        self.layers = layers
        self.printTimeMinutes = printTimeMinutes
        self.filamentGrams = filamentGrams
        self.sliceFresh = sliceFresh
    }

    public var formattedDuration: String? {
        guard let minutes = printTimeMinutes, minutes.isFinite, minutes >= 0 else { return nil }
        let totalSec = Int((minutes * 60).rounded())
        if totalSec == 0 { return "0m" }
        let hrs = totalSec / 3600
        let mins = (totalSec % 3600) / 60
        let secs = totalSec % 60
        if hrs > 0 {
            return secs > 0 ? "\(hrs)h \(mins)m \(secs)s" : "\(hrs)h \(mins)m"
        }
        if mins > 0 {
            return secs > 0 ? "\(mins)m \(secs)s" : "\(mins)m"
        }
        return "\(secs)s"
    }

    enum CodingKeys: String, CodingKey {
        case status, summary, printer, material, layers
        case printTimeMinutes = "print_time_minutes"
        case filamentGrams = "filament_grams"
        case sliceFresh = "slice_fresh"
    }
}

public struct EngineeringRevisionCostEvidence: Equatable, Hashable, Sendable, Codable {
    public let status: String
    public let summary: String
    public let currency: String?
    public let currentUnitCost: Double?
    public let proposedUnitCost: Double?
    public let deltaUnitCost: Double?
    public let toolingCost: Double?
    public let leadTimeDays: Int?
    public let notes: String?

    public init(
        status: String,
        summary: String,
        currency: String? = nil,
        currentUnitCost: Double? = nil,
        proposedUnitCost: Double? = nil,
        deltaUnitCost: Double? = nil,
        toolingCost: Double? = nil,
        leadTimeDays: Int? = nil,
        notes: String? = nil
    ) {
        self.status = status
        self.summary = summary
        self.currency = currency
        self.currentUnitCost = currentUnitCost
        self.proposedUnitCost = proposedUnitCost
        self.deltaUnitCost = deltaUnitCost
        self.toolingCost = toolingCost
        self.leadTimeDays = leadTimeDays
        self.notes = notes
    }

    enum CodingKeys: String, CodingKey {
        case status, summary, currency
        case currentUnitCost = "current_unit_cost"
        case proposedUnitCost = "proposed_unit_cost"
        case deltaUnitCost = "delta_unit_cost"
        case toolingCost = "tooling_cost"
        case leadTimeDays = "lead_time_days"
        case notes
    }
}

public struct EngineeringRevisionProposal: Identifiable, Equatable, Hashable, Sendable, Codable {
    public let id: String
    public let requestID: String
    public let partID: String
    public let proposalNumber: Int
    public let agentName: String
    public let summary: String
    public let rationale: String
    public let affectedFiles: [String]
    public let fit: EngineeringRevisionFitEvidence?
    public let slice: EngineeringRevisionSliceEvidence?
    public let cost: EngineeringRevisionCostEvidence?
    public let contentDigest: String
    public let createdAt: String

    public init(
        id: String,
        requestID: String,
        partID: String,
        proposalNumber: Int,
        agentName: String,
        summary: String,
        rationale: String = "",
        affectedFiles: [String] = [],
        fit: EngineeringRevisionFitEvidence? = nil,
        slice: EngineeringRevisionSliceEvidence? = nil,
        cost: EngineeringRevisionCostEvidence? = nil,
        contentDigest: String,
        createdAt: String
    ) {
        self.id = id
        self.requestID = requestID
        self.partID = partID
        self.proposalNumber = proposalNumber
        self.agentName = agentName
        self.summary = summary
        self.rationale = rationale
        self.affectedFiles = affectedFiles
        self.fit = fit
        self.slice = slice
        self.cost = cost
        self.contentDigest = contentDigest
        self.createdAt = createdAt
    }

    public var shortDigest: String {
        guard contentDigest.count > 24 else { return contentDigest }
        return "\(contentDigest.prefix(16))…\(contentDigest.suffix(8))"
    }

    enum CodingKeys: String, CodingKey {
        case id
        case requestID = "request_id"
        case partID = "part_id"
        case proposalNumber = "proposal_number"
        case agentName = "agent_name"
        case summary, rationale
        case affectedFiles = "affected_files"
        case fit, slice, cost
        case contentDigest = "content_digest"
        case createdAt = "created_at"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        requestID = try c.decode(String.self, forKey: .requestID)
        partID = try c.decode(String.self, forKey: .partID)
        proposalNumber = try c.decode(Int.self, forKey: .proposalNumber)
        agentName = try c.decode(String.self, forKey: .agentName)
        summary = try c.decode(String.self, forKey: .summary)
        rationale = (try? c.decode(String.self, forKey: .rationale)) ?? ""
        affectedFiles = (try? c.decode([String].self, forKey: .affectedFiles)) ?? []
        fit = try c.decodeIfPresent(EngineeringRevisionFitEvidence.self, forKey: .fit)
        slice = try c.decodeIfPresent(EngineeringRevisionSliceEvidence.self, forKey: .slice)
        cost = try c.decodeIfPresent(EngineeringRevisionCostEvidence.self, forKey: .cost)
        contentDigest = try c.decode(String.self, forKey: .contentDigest)
        createdAt = try c.decode(String.self, forKey: .createdAt)
    }
}

public struct EngineeringRevisionEvent: Identifiable, Equatable, Hashable, Sendable, Codable {
    public var id: Int { seq }
    public let seq: Int
    public let requestID: String
    public let partID: String
    public let eventType: String
    public let fromStatus: String?
    public let toStatus: String
    public let requestVersion: Int
    public let actor: String
    public let actorRole: String
    public let proposalID: String?
    public let proposalDigest: String?
    public let note: String
    public let createdAt: String

    public init(
        seq: Int,
        requestID: String,
        partID: String,
        eventType: String,
        fromStatus: String? = nil,
        toStatus: String,
        requestVersion: Int,
        actor: String,
        actorRole: String,
        proposalID: String? = nil,
        proposalDigest: String? = nil,
        note: String = "",
        createdAt: String
    ) {
        self.seq = seq
        self.requestID = requestID
        self.partID = partID
        self.eventType = eventType
        self.fromStatus = fromStatus
        self.toStatus = toStatus
        self.requestVersion = requestVersion
        self.actor = actor
        self.actorRole = actorRole
        self.proposalID = proposalID
        self.proposalDigest = proposalDigest
        self.note = note
        self.createdAt = createdAt
    }

    enum CodingKeys: String, CodingKey {
        case seq
        case requestID = "request_id"
        case partID = "part_id"
        case eventType = "event_type"
        case fromStatus = "from_status"
        case toStatus = "to_status"
        case requestVersion = "request_version"
        case actor
        case actorRole = "actor_role"
        case proposalID = "proposal_id"
        case proposalDigest = "proposal_digest"
        case note
        case createdAt = "created_at"
    }
}

public struct EngineeringRevisionRequest: Identifiable, Equatable, Hashable, Sendable, Codable {
    public let id: String
    public let partID: String
    public let partName: String
    public let status: String
    public let version: Int
    public let prompt: String
    public let constraints: String
    public let requestedBy: String
    public let requestedRole: String
    public let proposalID: String?
    public let proposalDigest: String?
    public let decisionBy: String?
    public let decisionRole: String?
    public let decisionNote: String?
    public let decisionAt: String?
    public let createdAt: String
    public let updatedAt: String
    public let latestProposal: EngineeringRevisionProposal?
    public let proposals: [EngineeringRevisionProposal]
    public let history: [EngineeringRevisionEvent]

    public init(
        id: String,
        partID: String,
        partName: String,
        status: String,
        version: Int,
        prompt: String,
        constraints: String = "",
        requestedBy: String,
        requestedRole: String,
        proposalID: String? = nil,
        proposalDigest: String? = nil,
        decisionBy: String? = nil,
        decisionRole: String? = nil,
        decisionNote: String? = nil,
        decisionAt: String? = nil,
        createdAt: String,
        updatedAt: String,
        latestProposal: EngineeringRevisionProposal? = nil,
        proposals: [EngineeringRevisionProposal] = [],
        history: [EngineeringRevisionEvent] = []
    ) {
        self.id = id
        self.partID = partID
        self.partName = partName
        self.status = status
        self.version = version
        self.prompt = prompt
        self.constraints = constraints
        self.requestedBy = requestedBy
        self.requestedRole = requestedRole
        self.proposalID = proposalID
        self.proposalDigest = proposalDigest
        self.decisionBy = decisionBy
        self.decisionRole = decisionRole
        self.decisionNote = decisionNote
        self.decisionAt = decisionAt
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.latestProposal = latestProposal
        self.proposals = proposals
        self.history = history
    }

    public var parsedStatus: RevisionRequestStatus? {
        RevisionRequestStatus(rawValue: status.trimmingCharacters(in: .whitespacesAndNewlines).lowercased())
    }

    public var activeProposal: EngineeringRevisionProposal? {
        if let latestProposal { return latestProposal }
        if let proposalID, let matched = proposals.first(where: { $0.id == proposalID }) {
            return matched
        }
        return proposals.first
    }

    public var canApprove: Bool {
        guard parsedStatus == .proposed, let proposal = activeProposal else { return false }
        return !proposal.id.isEmpty && !proposal.contentDigest.isEmpty
    }

    public var canReject: Bool {
        parsedStatus == .proposed
    }

    public var canCorrect: Bool {
        guard let parsedStatus else { return false }
        return parsedStatus == .pending || parsedStatus == .proposed || parsedStatus == .rejected
    }

    public var canWithdraw: Bool {
        guard let parsedStatus else { return false }
        return parsedStatus == .pending || parsedStatus == .proposed
    }

    enum CodingKeys: String, CodingKey {
        case id
        case partID = "part_id"
        case partName = "part_name"
        case status, version, prompt, constraints
        case requestedBy = "requested_by"
        case requestedRole = "requested_role"
        case proposalID = "proposal_id"
        case proposalDigest = "proposal_digest"
        case decisionBy = "decision_by"
        case decisionRole = "decision_role"
        case decisionNote = "decision_note"
        case decisionAt = "decision_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
        case latestProposal = "latest_proposal"
        case proposals, history
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        partID = try c.decode(String.self, forKey: .partID)
        partName = (try? c.decode(String.self, forKey: .partName)) ?? partID
        status = try c.decode(String.self, forKey: .status)
        version = try c.decode(Int.self, forKey: .version)
        prompt = try c.decode(String.self, forKey: .prompt)
        constraints = (try? c.decode(String.self, forKey: .constraints)) ?? ""
        requestedBy = (try? c.decode(String.self, forKey: .requestedBy)) ?? ""
        requestedRole = (try? c.decode(String.self, forKey: .requestedRole)) ?? ""
        proposalID = try c.decodeIfPresent(String.self, forKey: .proposalID)
        proposalDigest = try c.decodeIfPresent(String.self, forKey: .proposalDigest)
        decisionBy = try c.decodeIfPresent(String.self, forKey: .decisionBy)
        decisionRole = try c.decodeIfPresent(String.self, forKey: .decisionRole)
        decisionNote = try c.decodeIfPresent(String.self, forKey: .decisionNote)
        decisionAt = try c.decodeIfPresent(String.self, forKey: .decisionAt)
        createdAt = try c.decode(String.self, forKey: .createdAt)
        updatedAt = try c.decode(String.self, forKey: .updatedAt)
        latestProposal = try c.decodeIfPresent(EngineeringRevisionProposal.self, forKey: .latestProposal)
        proposals = (try? c.decode([EngineeringRevisionProposal].self, forKey: .proposals)) ?? []
        history = (try? c.decode([EngineeringRevisionEvent].self, forKey: .history)) ?? []
    }
}

/// Live response payload of `GET /api/engineering/revisions[?part=<id>]`.
public struct EngineeringRevisionQueue: Equatable, Sendable, Codable {
    public static let defaultDisclaimer =
        "Decisions are recorded in .bomcad/ only. Approving a proposal does not modify project source files or execute local commands."

    public let project: String
    public let part: EngineeringRevisionPartSummary?
    public let appliesChanges: Bool
    public let disclaimer: String
    public let counts: EngineeringRevisionCounts
    public let requests: [EngineeringRevisionRequest]

    public init(
        project: String,
        part: EngineeringRevisionPartSummary? = nil,
        appliesChanges: Bool = false,
        disclaimer: String = EngineeringRevisionQueue.defaultDisclaimer,
        counts: EngineeringRevisionCounts = EngineeringRevisionCounts(),
        requests: [EngineeringRevisionRequest] = []
    ) {
        self.project = project
        self.part = part
        self.appliesChanges = appliesChanges
        self.disclaimer = disclaimer
        self.counts = counts
        self.requests = requests
    }

    enum CodingKeys: String, CodingKey {
        case project, part
        case appliesChanges = "applies_changes"
        case disclaimer, counts, requests
    }
}

/// Live response payload of `POST /api/engineering/revisions`.
public struct EngineeringRevisionMutation: Equatable, Sendable, Codable {
    public let project: String
    public let part: EngineeringRevisionPartSummary
    public let action: String
    public let appliesChanges: Bool
    public let disclaimer: String
    public let request: EngineeringRevisionRequest
    public let counts: EngineeringRevisionCounts
    public let requests: [EngineeringRevisionRequest]

    public init(
        project: String,
        part: EngineeringRevisionPartSummary,
        action: String,
        appliesChanges: Bool = false,
        disclaimer: String = EngineeringRevisionQueue.defaultDisclaimer,
        request: EngineeringRevisionRequest,
        counts: EngineeringRevisionCounts,
        requests: [EngineeringRevisionRequest]
    ) {
        self.project = project
        self.part = part
        self.action = action
        self.appliesChanges = appliesChanges
        self.disclaimer = disclaimer
        self.request = request
        self.counts = counts
        self.requests = requests
    }

    public var asQueue: EngineeringRevisionQueue {
        EngineeringRevisionQueue(
            project: project,
            part: part,
            appliesChanges: appliesChanges,
            disclaimer: disclaimer,
            counts: counts,
            requests: requests
        )
    }

    enum CodingKeys: String, CodingKey {
        case project, part, action
        case appliesChanges = "applies_changes"
        case disclaimer, request, counts, requests
    }
}

/// Strict request body for `POST /api/engineering/revisions` matching `RevisionPostBody`
/// (`#[serde(deny_unknown_fields)]` on `crates/server/src/revisions.rs`).
public struct EngineeringRevisionActionRequest: Equatable, Sendable, Encodable {
    public let action: String
    public let part: String
    public let id: String?
    public let expectedVersion: Int?
    public let prompt: String?
    public let constraints: String?
    public let note: String?
    public let reason: String?
    public let confirm: Bool?
    public let proposalID: String?
    public let proposalDigest: String?

    public init(
        action: String,
        part: String,
        id: String? = nil,
        expectedVersion: Int? = nil,
        prompt: String? = nil,
        constraints: String? = nil,
        note: String? = nil,
        reason: String? = nil,
        confirm: Bool? = nil,
        proposalID: String? = nil,
        proposalDigest: String? = nil
    ) {
        self.action = action
        self.part = part.trimmingCharacters(in: .whitespacesAndNewlines)
        self.id = Self.trimmedOptional(id)
        self.expectedVersion = expectedVersion
        self.prompt = Self.trimmedOptional(prompt)
        self.constraints = Self.trimmedOptional(constraints)
        self.note = Self.trimmedOptional(note)
        self.reason = Self.trimmedOptional(reason)
        self.confirm = confirm
        self.proposalID = Self.trimmedOptional(proposalID)
        self.proposalDigest = Self.trimmedOptional(proposalDigest)
    }

    public static func create(
        part: String,
        prompt: String,
        constraints: String? = nil
    ) -> EngineeringRevisionActionRequest {
        EngineeringRevisionActionRequest(
            action: "request",
            part: part,
            prompt: prompt,
            constraints: constraints
        )
    }

    public static func correct(
        part: String,
        id: String,
        expectedVersion: Int,
        prompt: String,
        constraints: String? = nil,
        note: String? = nil
    ) -> EngineeringRevisionActionRequest {
        EngineeringRevisionActionRequest(
            action: "correct",
            part: part,
            id: id,
            expectedVersion: expectedVersion,
            prompt: prompt,
            constraints: constraints,
            note: note
        )
    }

    public static func withdraw(
        part: String,
        id: String,
        expectedVersion: Int,
        reason: String? = nil
    ) -> EngineeringRevisionActionRequest {
        EngineeringRevisionActionRequest(
            action: "withdraw",
            part: part,
            id: id,
            expectedVersion: expectedVersion,
            reason: reason
        )
    }

    public static func approve(
        part: String,
        id: String,
        expectedVersion: Int,
        proposalID: String,
        proposalDigest: String,
        note: String? = nil,
        confirm: Bool
    ) -> EngineeringRevisionActionRequest {
        EngineeringRevisionActionRequest(
            action: "approve",
            part: part,
            id: id,
            expectedVersion: expectedVersion,
            note: note,
            confirm: confirm,
            proposalID: proposalID,
            proposalDigest: proposalDigest
        )
    }

    public static func reject(
        part: String,
        id: String,
        expectedVersion: Int,
        reason: String
    ) -> EngineeringRevisionActionRequest {
        EngineeringRevisionActionRequest(
            action: "reject",
            part: part,
            id: id,
            expectedVersion: expectedVersion,
            reason: reason
        )
    }

    enum CodingKeys: String, CodingKey {
        case action, part, id
        case expectedVersion = "expected_version"
        case prompt, constraints, note, reason, confirm
        case proposalID = "proposal_id"
        case proposalDigest = "proposal_digest"
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(action, forKey: .action)
        try c.encode(part, forKey: .part)
        try c.encodeIfPresent(id, forKey: .id)
        try c.encodeIfPresent(expectedVersion, forKey: .expectedVersion)
        try c.encodeIfPresent(prompt, forKey: .prompt)
        try c.encodeIfPresent(constraints, forKey: .constraints)
        try c.encodeIfPresent(note, forKey: .note)
        try c.encodeIfPresent(reason, forKey: .reason)
        try c.encodeIfPresent(confirm, forKey: .confirm)
        try c.encodeIfPresent(proposalID, forKey: .proposalID)
        try c.encodeIfPresent(proposalDigest, forKey: .proposalDigest)
    }

    private static func trimmedOptional(_ raw: String?) -> String? {
        guard let raw else { return nil }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}
