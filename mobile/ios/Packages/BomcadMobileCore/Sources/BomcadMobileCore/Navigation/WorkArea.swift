import Foundation

/// Top-left area hierarchy shared identically across Bomcad Mac, Web (`web/app`), iOS/iPadOS, and Android.
/// Underneath each area sits its active context:
/// - Engineering -> Project folder
/// - Operations  -> Workspace
/// - Books       -> Company
///
/// Invariant: Books and Operations work standalone out of the box without requiring an open CAD project.
public enum WorkArea: String, CaseIterable, Identifiable, Sendable, Codable {
    case engineering
    case operations
    case books

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .engineering: return "Engineering"
        case .operations: return "Operations"
        case .books: return "Books"
        }
    }

    public var contextCaption: String {
        switch self {
        case .engineering: return "Project folder"
        case .operations: return "Workspace"
        case .books: return "Company"
        }
    }

    public var fallbackSubtitle: String {
        switch self {
        case .engineering: return "Project folder"
        case .operations: return "Current workspace"
        case .books: return "Company records"
        }
    }

    public var systemImage: String {
        switch self {
        case .engineering: return "cube.transparent"
        case .operations: return "building.2"
        case .books: return "books.vertical"
        }
    }
}

/// Capability-gated 3-Area availability and single-vs-multi scope switching rules
/// derived from `/api/v2/health`, `/api/v2/tenants`, `/api/engineering`, and `/api/books/vaults`.
public struct AreaCapabilities: Equatable, Sendable {
    public let engineeringAvailable: Bool
    public let operationsAvailable: Bool
    public let booksAvailable: Bool

    public init(
        engineeringAvailable: Bool = true,
        operationsAvailable: Bool = true,
        booksAvailable: Bool = true
    ) {
        self.engineeringAvailable = engineeringAvailable
        self.operationsAvailable = operationsAvailable
        self.booksAvailable = booksAvailable
    }

    public static func evaluate(
        health: ServerHealth?,
        engineeringLoaded: Bool,
        engineeringError: BomcadAPIError?,
        booksLoaded: Bool,
        booksError: BomcadAPIError?,
        requiresServerSignIn: Bool,
        hasAuthorizedTenants: Bool = false
    ) -> AreaCapabilities {
        if requiresServerSignIn {
            return AreaCapabilities(
                engineeringAvailable: false,
                operationsAvailable: true,
                booksAvailable: false
            )
        }

        let isV2 = health?.isV2 == true || hasAuthorizedTenants
        let webERP = isV2 || (health?.webERPAvailable ?? true)
        let engUnavailable = !engineeringLoaded && Self.isCapabilityDenial(engineeringError)

        // On Bomcad v2 servers, Books works directly for every tenant without needing an open CAD project
        // or legacy `/api/books/vaults` probe unless explicitly forbidden (403).
        let booksDenied: Bool
        if isV2 {
            booksDenied = booksError?.isPermissionDenied == true
        } else {
            booksDenied = !webERP || (!booksLoaded && Self.isCapabilityDenial(booksError))
        }

        return AreaCapabilities(
            engineeringAvailable: !engUnavailable,
            operationsAvailable: webERP,
            booksAvailable: !booksDenied
        )
    }

    public func isAvailable(_ area: WorkArea) -> Bool {
        switch area {
        case .engineering: return engineeringAvailable
        case .operations: return operationsAvailable
        case .books: return booksAvailable
        }
    }

    public var availableAreas: [WorkArea] {
        WorkArea.allCases.filter { isAvailable($0) }
    }

    public var visibleAreas: [WorkArea] {
        let areas = availableAreas
        return areas.isEmpty ? [.operations] : areas
    }

    public var canSwitchArea: Bool {
        availableAreas.count > 1
    }

    public func resolvedArea(preferring requested: WorkArea) -> WorkArea {
        if isAvailable(requested) {
            return requested
        }
        return visibleAreas.first ?? .operations
    }

    /// Render a Books company switcher chevron ONLY when more than one vault/company exists.
    public static func canSwitchBooksCompany(vaultCount: Int) -> Bool {
        vaultCount > 1
    }

    /// Render an Operations company filter switcher ONLY when more than one company exists.
    public static func canSwitchOperationsCompany(companyCount: Int) -> Bool {
        companyCount > 1
    }

    private static func isCapabilityDenial(_ error: BomcadAPIError?) -> Bool {
        guard let error else { return false }
        return error.isPermissionDenied || error.isNotFound
    }
}
