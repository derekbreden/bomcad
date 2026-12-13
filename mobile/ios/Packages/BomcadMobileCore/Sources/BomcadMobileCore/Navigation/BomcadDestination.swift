import Foundation

public enum EngineeringSection: String, CaseIterable, Identifiable, Sendable, Codable {
    case parts
    case materials
    case checks
    case changes
    case guides

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .parts: return "Parts"
        case .materials: return "Materials"
        case .checks: return "Checks"
        case .changes: return "Changes"
        case .guides: return "Guides"
        }
    }

    public var systemImage: String {
        switch self {
        case .parts: return "cube"
        case .materials: return "list.bullet.rectangle"
        case .checks: return "checkmark.circle"
        case .changes: return "clock.arrow.circlepath"
        case .guides: return "book.pages"
        }
    }

    /// True when this section has a first-class native SwiftUI view (with optional web fallback).
    public var hasNativeView: Bool {
        self == .parts || self == .materials
    }
}

public enum EngineeringPartMode: String, CaseIterable, Identifiable, Sendable, Codable {
    case threeD = "3d"
    case print = "print"
    case fit = "fit"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .threeD: return "3D"
        case .print: return "Print"
        case .fit: return "Fit"
        }
    }

    public var systemImage: String {
        switch self {
        case .threeD: return "view.3d"
        case .print: return "printer"
        case .fit: return "ruler"
        }
    }
}

public struct EngineeringLocation: Equatable, Hashable, Sendable, Codable {
    public var section: EngineeringSection
    public var partID: String?
    public var mode: EngineeringPartMode
    public var layer: Int
    public var fitA: String?
    public var fitB: String?

    public init(
        section: EngineeringSection = .parts,
        partID: String? = nil,
        mode: EngineeringPartMode = .threeD,
        layer: Int = 1,
        fitA: String? = nil,
        fitB: String? = nil
    ) {
        self.section = section
        self.partID = partID?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        self.mode = mode
        self.layer = max(1, layer)
        self.fitA = fitA?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        self.fitB = fitB?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
    }
}

public enum OperationsSectionGroup: String, CaseIterable, Identifiable, Sendable, Codable {
    case core = ""
    case product = "Product"
    case production = "Production"
    case commercial = "Commercial"
    case finance = "Finance"

    public var id: String { rawValue }
}

public enum OperationsRoute: String, CaseIterable, Identifiable, Sendable, Codable {
    case overview = "overview"
    case copilots = "copilots"
    case configurator = "configurator"
    case etoEcm = "eto-ecm"
    case mrp = "mrp"
    case ledger = "ledger"
    case mes = "mes"
    case wmsPm = "wms-pm"
    case sapAtp = "sap-atp"
    case field = "field"
    case finance = "finance"
    case compliance = "compliance"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .overview: return "Overview"
        case .copilots: return "Approvals"
        case .configurator: return "Configurator"
        case .etoEcm: return "Engineering changes"
        case .mrp: return "Planning"
        case .ledger: return "Inventory"
        case .mes: return "Shop floor"
        case .wmsPm: return "Warehouse"
        case .sapAtp: return "Sales & availability"
        case .field: return "Field service"
        case .finance: return "Journal"
        case .compliance: return "Compliance"
        }
    }

    public var group: OperationsSectionGroup {
        switch self {
        case .overview, .copilots: return .core
        case .configurator, .etoEcm: return .product
        case .mrp, .ledger, .mes, .wmsPm: return .production
        case .sapAtp, .field: return .commercial
        case .finance, .compliance: return .finance
        }
    }

    public var systemImage: String {
        switch self {
        case .overview: return "square.grid.2x2"
        case .copilots: return "checkmark.seal"
        case .configurator: return "slider.horizontal.3"
        case .etoEcm: return "arrow.triangle.branch"
        case .mrp: return "calendar.badge.clock"
        case .ledger: return "shippingbox"
        case .mes: return "wrench.and.screwdriver"
        case .wmsPm: return "building.columns"
        case .sapAtp: return "cart"
        case .field: return "hammer"
        case .finance: return "doc.text"
        case .compliance: return "checkmark.shield"
        }
    }

    public static func routes(in group: OperationsSectionGroup) -> [OperationsRoute] {
        allCases.filter { $0.group == group }
    }
}

public enum BooksSection: String, CaseIterable, Identifiable, Sendable, Codable {
    case review = "review"
    case moneyOut = "money_out"
    case moneyIn = "money_in"
    case banking = "banking"
    case buildsClose = "builds_close"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .review: return "Review"
        case .moneyOut: return "Money out"
        case .moneyIn: return "Money in"
        case .banking: return "Banking"
        case .buildsClose: return "Builds & close"
        }
    }

    public var systemImage: String {
        switch self {
        case .review: return "square.grid.2x2"
        case .moneyOut: return "arrow.up.right.square"
        case .moneyIn: return "arrow.down.left.square"
        case .banking: return "building.columns"
        case .buildsClose: return "archivebox"
        }
    }
}

/// Unified single-hierarchy destination across all three Bomcad areas.
public enum BomcadDestination: Equatable, Hashable, Sendable, Codable {
    case engineering(EngineeringLocation)
    case operations(OperationsRoute)
    case books(BooksSection)

    public var area: WorkArea {
        switch self {
        case .engineering: return .engineering
        case .operations: return .operations
        case .books: return .books
        }
    }

    public var title: String {
        switch self {
        case .engineering(let loc): return loc.section.title
        case .operations(let route): return route.title
        case .books(let section): return section.title
        }
    }

    public var canonicalHash: String {
        DeepLinkRouter.hash(for: self)
    }
}

private extension String {
    var nilIfEmpty: String? {
        isEmpty ? nil : self
    }
}
