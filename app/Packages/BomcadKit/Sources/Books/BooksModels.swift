import Design
import Foundation

/// Re-export shared display preferences under Books names.
public typealias BooksDensity = WebAppDensity
public typealias BooksAppearance = WebAppAppearance

public extension WebAppDensity {
    static let booksDefaultsKey = "bomcad.books.density"
}

public extension WebAppAppearance {
    static let booksDefaultsKey = "bomcad.books.appearance"
}

/// The five destinations in the native Mac Books sidebar, mapped to `web/app` Books routes.
public enum BooksSection: String, CaseIterable, Identifiable, Hashable, Sendable {
    case review
    case moneyOut
    case moneyIn
    case reconcile
    case builds

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .review: "Review"
        case .moneyOut: "Money out"
        case .moneyIn: "Money in"
        case .reconcile: "Banking"
        case .builds: "Builds & close"
        }
    }

    public var symbol: String {
        switch self {
        case .review: "chart.bar.doc.horizontal"
        case .moneyOut: "arrow.up.right.square"
        case .moneyIn: "arrow.down.left.square"
        case .reconcile: "building.columns"
        case .builds: "wrench.and.screwdriver"
        }
    }

    public var route: String {
        switch self {
        case .review: "books/review"
        case .moneyOut: "books/money-out"
        case .moneyIn: "books/money-in"
        case .reconcile: "books/banking"
        case .builds: "books/builds-close"
        }
    }
}

/// Persisted metadata identifying a private company folder managed by Bomcad Books.
public struct BooksCompanyMeta: Codable, Hashable, Sendable {
    public let tenantSlug: String
    public let companyCode: String
    public let legalName: String
    public let currency: String
    public let fiscalYearStartMonth: Int
    public let linkedCadProject: String?

    enum CodingKeys: String, CodingKey {
        case tenantSlug = "tenant_slug"
        case companyCode = "company_code"
        case legalName = "legal_name"
        case currency
        case fiscalYearStartMonth = "fiscal_year_start_month"
        case linkedCadProject = "linked_cad_project"
    }

    public init(
        tenantSlug: String,
        companyCode: String,
        legalName: String,
        currency: String = "USD",
        fiscalYearStartMonth: Int = 1,
        linkedCadProject: String? = nil
    ) {
        self.tenantSlug = tenantSlug
        self.companyCode = companyCode
        self.legalName = legalName
        self.currency = currency
        self.fiscalYearStartMonth = fiscalYearStartMonth
        self.linkedCadProject = linkedCadProject
    }
}

/// Summary of an open company folder shown in `BooksSidebar`, `BooksInspectorPane`, and window titles.
public struct BooksVaultSummary: Hashable, Sendable {
    public let vaultPath: String
    public let meta: BooksCompanyMeta
    public let eventCount: Int

    public init(vaultPath: String, meta: BooksCompanyMeta, eventCount: Int = 0) {
        self.vaultPath = vaultPath
        self.meta = meta
        self.eventCount = eventCount
    }
}
