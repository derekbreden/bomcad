import AppKit
import Design
import Engine
import Observation
import SwiftUI

// MARK: - Density, Appearance & Metrics System

/// Two-mode ergonomic density system: calm spacious default vs. high-density power mode.
public enum ErpDensity: String, CaseIterable, Identifiable, Hashable, Sendable {
    case comfortable
    case dense

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .comfortable: "Comfortable"
        case .dense: "Dense"
        }
    }

    public var metrics: ErpMetrics { ErpMetrics(density: self) }
}

/// Serious in-app Light · Dark · System appearance selector.
public enum ErpAppearance: String, CaseIterable, Identifiable, Hashable, Sendable {
    case light
    case dark
    case system

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .light: "Light"
        case .dark: "Dark"
        case .system: "System"
        }
    }

    public var symbol: String {
        switch self {
        case .light: "☀"
        case .dark: "☾"
        case .system: "◐"
        }
    }

    public var colorScheme: ColorScheme? {
        switch self {
        case .light: .light
        case .dark: .dark
        case .system: nil
        }
    }
}

/// Real ergonomic layout & typography metrics computed deterministically from `ErpDensity`.
public struct ErpMetrics: Hashable, Sendable {
    public let density: ErpDensity

    public let pagePadding: CGFloat
    public let sectionSpacing: CGFloat
    public let cardPadding: CGFloat
    public let cardInnerSpacing: CGFloat
    public let cardCornerRadius: CGFloat

    public let kpiGridGap: CGFloat
    public let kpiCardPadding: CGFloat
    public let kpiMinWidth: CGFloat
    public let kpiValueSize: CGFloat
    public let kpiTitleSize: CGFloat
    public let kpiSubtitleSize: CGFloat

    public let rowVerticalPadding: CGFloat
    public let headerVerticalPadding: CGFloat
    public let rowHorizontalPadding: CGFloat
    public let minRowHeight: CGFloat
    public let usesZebraStriping: Bool
    public let zebraOpacity: Double

    public let bodySize: CGFloat
    public let monoSize: CGFloat
    public let captionSize: CGFloat
    public let headlineSize: CGFloat
    public let headerColumnSize: CGFloat

    public let badgeHorizontalPadding: CGFloat
    public let badgeVerticalPadding: CGFloat
    public let badgeFontSize: CGFloat
    public let listItemSpacing: CGFloat

    public init(density: ErpDensity) {
        self.density = density
        switch density {
        case .comfortable:
            pagePadding = 20
            sectionSpacing = 18
            cardPadding = 18
            cardInnerSpacing = 14
            cardCornerRadius = 12

            kpiGridGap = 14
            kpiCardPadding = 15
            kpiMinWidth = 195
            kpiValueSize = 20
            kpiTitleSize = 11.5
            kpiSubtitleSize = 11.5

            rowVerticalPadding = 10
            headerVerticalPadding = 8
            rowHorizontalPadding = 8
            minRowHeight = 42
            usesZebraStriping = false
            zebraOpacity = 0.0

            bodySize = 13
            monoSize = 12.5
            captionSize = 11.5
            headlineSize = 14.5
            headerColumnSize = 11

            badgeHorizontalPadding = 9
            badgeVerticalPadding = 3.5
            badgeFontSize = 11
            listItemSpacing = 12

        case .dense:
            pagePadding = 11
            sectionSpacing = 10
            cardPadding = 11
            cardInnerSpacing = 8
            cardCornerRadius = 8

            kpiGridGap = 8
            kpiCardPadding = 8
            kpiMinWidth = 160
            kpiValueSize = 15.5
            kpiTitleSize = 10.5
            kpiSubtitleSize = 10.5

            rowVerticalPadding = 3.5
            headerVerticalPadding = 4.5
            rowHorizontalPadding = 6
            minRowHeight = 26
            usesZebraStriping = true
            zebraOpacity = 0.03

            bodySize = 11.5
            monoSize = 11.5
            captionSize = 10.5
            headlineSize = 12.5
            headerColumnSize = 10

            badgeHorizontalPadding = 6.5
            badgeVerticalPadding = 2
            badgeFontSize = 10
            listItemSpacing = 6
        }
    }

    public var bodyFont: Font { .system(size: bodySize) }
    public var bodyMediumFont: Font { .system(size: bodySize, weight: .medium) }
    public var bodySemiboldFont: Font { .system(size: bodySize, weight: .semibold) }
    public var monoFont: Font { .system(size: monoSize, design: .monospaced) }
    public var monoSemiboldFont: Font { .system(size: monoSize, weight: .semibold, design: .monospaced) }
    public var captionFont: Font { .system(size: captionSize) }
    public var captionMediumFont: Font { .system(size: captionSize, weight: .medium) }
    public var captionMonoFont: Font { .system(size: max(captionSize - 0.5, 9.5), design: .monospaced) }
    public var headlineFont: Font { .system(size: headlineSize, weight: .semibold) }
    public var columnHeaderFont: Font { .system(size: headerColumnSize, weight: .semibold) }
    public var controlSize: ControlSize { density == .dense ? .mini : .small }
}

extension EnvironmentValues {
    @Entry var erpMetrics: ErpMetrics = ErpDensity.comfortable.metrics
}

/// Calibrated WCAG AAA Light & Dark mode color tokens for the native ERP workbench.
private struct ErpTheme {
    let scheme: ColorScheme

    var isDark: Bool { scheme == .dark }

    var canvasBackground: Color {
        isDark
            ? Color(red: 0.082, green: 0.092, blue: 0.108)
            : Color(red: 0.955, green: 0.962, blue: 0.972)
    }

    var toolbarBackground: Color {
        isDark
            ? Color(red: 0.105, green: 0.118, blue: 0.138)
            : Color(red: 0.985, green: 0.988, blue: 0.992)
    }

    var cardBackground: Color {
        isDark
            ? Color(red: 0.128, green: 0.142, blue: 0.164)
            : Color.white
    }

    var nestedSurface: Color {
        isDark
            ? Color(red: 0.160, green: 0.176, blue: 0.204)
            : Color(red: 0.968, green: 0.974, blue: 0.982)
    }

    var sidebarBackground: Color {
        isDark
            ? Color(red: 0.108, green: 0.120, blue: 0.140)
            : Color(red: 0.974, green: 0.978, blue: 0.985)
    }

    var cardBorder: Color {
        isDark ? Color.white.opacity(0.11) : Color.black.opacity(0.085)
    }

    func dividerColor(density: ErpDensity) -> Color {
        if isDark {
            return Color.white.opacity(density == .comfortable ? 0.075 : 0.10)
        }
        return Color.black.opacity(density == .comfortable ? 0.065 : 0.09)
    }

    func zebraFill(metrics: ErpMetrics) -> Color {
        guard metrics.usesZebraStriping else { return .clear }
        return Color.primary.opacity(isDark ? 0.035 : metrics.zebraOpacity)
    }

    var primaryText: Color {
        isDark ? Color(red: 0.945, green: 0.958, blue: 0.975) : Color(red: 0.09, green: 0.11, blue: 0.14)
    }

    var secondaryText: Color {
        isDark ? Color(red: 0.72, green: 0.76, blue: 0.82) : Color(red: 0.32, green: 0.36, blue: 0.42)
    }

    var accent: Color {
        isDark
            ? Color(red: 0.36, green: 0.91, blue: 0.84)
            : Color(red: 0.00, green: 0.37, blue: 0.36)
    }

    var pass: Color {
        isDark
            ? Color(red: 0.34, green: 0.88, blue: 0.54)
            : Color(red: 0.08, green: 0.43, blue: 0.23)
    }

    var warning: Color {
        isDark
            ? Color(red: 0.99, green: 0.76, blue: 0.28)
            : Color(red: 0.62, green: 0.31, blue: 0.00)
    }

    var fail: Color {
        isDark
            ? Color(red: 0.99, green: 0.50, blue: 0.48)
            : Color(red: 0.71, green: 0.14, blue: 0.10)
    }

    var prominentAccentFill: Color {
        isDark
            ? Color(red: 0.06, green: 0.47, blue: 0.45)
            : Color(red: 0.00, green: 0.39, blue: 0.38)
    }

    var prominentPassFill: Color {
        isDark
            ? Color(red: 0.10, green: 0.49, blue: 0.26)
            : Color(red: 0.09, green: 0.44, blue: 0.24)
    }

    var prominentFailFill: Color {
        isDark
            ? Color(red: 0.72, green: 0.16, blue: 0.14)
            : Color(red: 0.71, green: 0.14, blue: 0.10)
    }

    func resolve(_ tint: Color) -> Color {
        if tint == Palette.marine { return accent }
        if tint == Palette.pass { return pass }
        if tint == Palette.warning { return warning }
        if tint == Palette.fail { return fail }
        if tint == .secondary { return secondaryText }
        return tint
    }
}

// MARK: - ERP Sections & Model

/// The destinations available for a folder in Operations.
public enum ErpSection: String, CaseIterable, Identifiable, Sendable {
    case overview
    case copilotsDocs
    case configurator
    case engineeringChanges
    case planning
    case inventory
    case shopFloor
    case warehouse
    case salesAvailability
    case fieldService
    case journal
    case auditCompliance

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .overview: "Overview"
        case .copilotsDocs: "Approvals"
        case .configurator: "Configurator"
        case .engineeringChanges: "Engineering changes"
        case .planning: "Planning"
        case .inventory: "Inventory"
        case .shopFloor: "Shop floor"
        case .warehouse: "Warehouse"
        case .salesAvailability: "Sales & availability"
        case .fieldService: "Field service"
        case .journal: "Journal"
        case .auditCompliance: "Compliance"
        }
    }

    public var systemImage: String {
        switch self {
        case .overview: "square.grid.2x2"
        case .copilotsDocs: "checklist"
        case .configurator: "cube.transparent"
        case .engineeringChanges: "arrow.triangle.branch"
        case .planning: "calendar"
        case .inventory: "shippingbox"
        case .shopFloor: "gearshape.2"
        case .warehouse: "building.2"
        case .salesAvailability: "cart"
        case .fieldService: "wrench.and.screwdriver"
        case .journal: "book.pages"
        case .auditCompliance: "checkmark.shield"
        }
    }

    var route: String {
        switch self {
        case .overview: "overview"
        case .copilotsDocs: "copilots"
        case .configurator: "configurator"
        case .engineeringChanges: "eto-ecm"
        case .planning: "mrp"
        case .inventory: "ledger"
        case .shopFloor: "mes"
        case .warehouse: "wms-pm"
        case .salesAvailability: "sap-atp"
        case .fieldService: "field"
        case .journal: "finance"
        case .auditCompliance: "compliance"
        }
    }

    var isSharedPage: Bool {
        switch self {
        case .engineeringChanges, .shopFloor, .warehouse, .salesAvailability, .fieldService: true
        default: false
        }
    }

    var modes: (summary: String, details: String)? {
        switch self {
        case .overview: ("Summary", "Event history")
        case .copilotsDocs: ("Queue & PDFs", "Proposals")
        case .planning: ("Plan", "What-if")
        case .inventory: ("Stock", "Orders & receipts")
        case .journal: ("Entries", "Statements & posting")
        case .auditCompliance: ("Audit", "Validate & preview")
        default: nil
        }
    }

    var groupHeading: String? {
        switch self {
        case .configurator: "Product"
        case .planning: "Production"
        case .salesAvailability: "Commercial"
        case .journal: "Finance"
        default: nil
        }
    }
}

/// Inline status feedback after executing `erp.copilot_decide` against the live Rust FFI engine.
public struct CopilotDecisionFeedback: Hashable, Sendable {
    public let proposalId: String
    public let isError: Bool
    public let isForbidden: Bool
    public let title: String
    public let message: String
    public let eventsEmitted: Int?
}

/// Live state for the Enterprise ERP workbench, driven entirely by `erp.*` FFI ops.
@MainActor
@Observable
public final class ErpWorkbenchModel {
    public static let densityDefaultsKey = "bomcad.erp.density"
    public static let appearanceDefaultsKey = "bomcad.erp.appearance"

    public let workspacePath: String
    @ObservationIgnored public var requests: Requests
    @ObservationIgnored private let userDefaults: UserDefaults

    public var section: ErpSection = .overview
    private var expandedSections: Set<ErpSection> = []
    var needsLedgerIndex: Bool
    var historyCompany = ""

    var showsSharedPage: Bool {
        get { section.isSharedPage || expandedSections.contains(section) }
        set {
            if newValue, section.modes != nil { expandedSections.insert(section) }
            else { expandedSections.remove(section) }
        }
    }

    var pageRole: ErpRbacRole {
        get { selectedRbacRole == .admin ? .auditor : selectedRbacRole }
        set { selectedRbacRole = newValue }
    }

    /// Zero-compromise 2-mode density persisted in `UserDefaults` (`bomcad.erp.density`).
    public var density: ErpDensity {
        didSet {
            userDefaults.set(density.rawValue, forKey: Self.densityDefaultsKey)
        }
    }

    /// Serious in-app Light · Dark · System appearance persisted in `UserDefaults` (`bomcad.erp.appearance`).
    public var appearance: ErpAppearance {
        didSet {
            userDefaults.set(appearance.rawValue, forKey: Self.appearanceDefaultsKey)
        }
    }

    public private(set) var overview: Loadable<ErpOverview> = .loading
    public private(set) var ledger: Loadable<ErpLedgerReport> = .loading
    public private(set) var mrp: Loadable<ErpMrpReport> = .loading
    public private(set) var journal: Loadable<ErpJournalReport> = .loading
    public private(set) var audit: Loadable<ErpAuditReport> = .loading
    public private(set) var copilots: Loadable<ErpCopilotsReport> = .loading

    // 3D Variant CPQ state
    public private(set) var families: Loadable<[ErpProductFamily]> = .loading
    public var selectedFamilyId: String = "VT-MCR"
    public var selections: [String: JSONValue] = [:]
    public private(set) var configuration: Loadable<ErpConfigureResult>? = nil
    public private(set) var isConfiguring = false

    // Sub-selections for Ledger, MRP, Journal, Audit, and Copilots filters
    public var selectedCompany: String?
    public var selectedMd04Part: String?
    public var journalCompanyFilter: String = "ALL"
    public var journalPeriodFilter: String = ""
    public var journalSearchQuery: String = ""
    public var expandedJournalEntryIds: Set<String> = []
    public var auditSeverityFilter: String = "all"
    public var complianceCountryFilter: String = "ALL"
    public var copilotStatusFilter: String = "all"
    public var expandedProposalIds: Set<String> = []

    // Interactive Human Approval Queue RBAC state (`erp.copilot_decide`)
    public var selectedRbacRole: ErpRbacRole = .buyer
    public private(set) var decidingProposalId: String? = nil
    public var copilotDecisionFeedback: CopilotDecisionFeedback? = nil

    // Interactive Material Master 360° Inspector state (`erp.part_360`)
    public var inspectedPartId: String? = nil
    public private(set) var part360: Loadable<ErpPart360> = .loading
    public private(set) var part360History: [String] = []

    // Printable PDF / Hybrid PDF/A-3b export feedback
    public private(set) var exportingPdfKind: String? = nil
    public private(set) var lastExportedPdf: ErpPdfExportResult? = nil
    public private(set) var pdfExportError: String? = nil

    // Browser Workbench launcher feedback
    public var browserLaunchNotice: (url: URL, command: String)?

    public init(
        workspacePath: String,
        requests: Requests,
        userDefaults: UserDefaults = .standard,
        initialDensity: ErpDensity? = nil,
        initialAppearance: ErpAppearance? = nil
    ) {
        self.workspacePath = workspacePath
        let root = URL(fileURLWithPath: workspacePath, isDirectory: true)
        func exists(_ path: String) -> Bool {
            FileManager.default.fileExists(atPath: root.appending(path: path).path)
        }
        self.needsLedgerIndex = exists("ledger/events") && !exists("server.sqlite")
            && !exists("hardware/ledger/materials.json")
            && (!exists(".bomcad/ledger.sqlite") || !exists("ledger/checkpoints"))
        self.requests = requests
        self.userDefaults = userDefaults
        self.density = initialDensity
            ?? userDefaults.string(forKey: Self.densityDefaultsKey).flatMap(ErpDensity.init(rawValue:))
            ?? .comfortable
        self.appearance = initialAppearance
            ?? userDefaults.string(forKey: Self.appearanceDefaultsKey).flatMap(ErpAppearance.init(rawValue:))
            ?? .system
    }

    public var metrics: ErpMetrics { density.metrics }

    public var selectedFamily: ErpProductFamily? {
        families.value?.first { $0.familyId == selectedFamilyId } ?? families.value?.first
    }

    public var activeCompanyLedger: ErpLedgerReport.CompanyLedger? {
        guard let list = ledger.value?.companies, !list.isEmpty else { return nil }
        if let selectedCompany, let match = list.first(where: { $0.company == selectedCompany }) {
            return match
        }
        return list.first
    }

    public var activeMd04List: ErpMrpReport.Md04List? {
        guard let list = mrp.value?.md04Lists, !list.isEmpty else { return nil }
        if let selectedMd04Part, let match = list.first(where: { $0.id == selectedMd04Part }) {
            return match
        }
        return list.first
    }

    public var filteredSapAnomalies: [ErpAuditReport.SapAudit.Anomaly] {
        guard let list = audit.value?.sap.anomalies else { return [] }
        if auditSeverityFilter == "all" { return list }
        return list.filter { $0.severity.caseInsensitiveCompare(auditSeverityFilter) == .orderedSame }
    }

    public var filteredComplianceArtifacts: [ErpAuditReport.ComplianceAudit.Artifact] {
        guard let list = audit.value?.compliance.artifacts else { return [] }
        let active = complianceCountryFilter.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        if active.isEmpty || active == "ALL" { return list }
        return list.filter { String($0.jurisdiction.prefix(2)).uppercased() == active }
    }

    public func selectComplianceCountry(_ code: String) {
        let normalized = code.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        if normalized.isEmpty || normalized == "ALL" {
            complianceCountryFilter = "ALL"
        } else if complianceCountryFilter.uppercased() == normalized {
            complianceCountryFilter = "ALL"
        } else {
            complianceCountryFilter = normalized
        }
    }

    public var filteredCopilotProposals: [ErpCopilotsReport.Proposal] {
        guard let list = copilots.value?.proposals else { return [] }
        if copilotStatusFilter == "all" { return list }
        return list.filter { $0.status.caseInsensitiveCompare(copilotStatusFilter) == .orderedSame }
    }

    public func toggleProposalEvidence(_ id: String) {
        if expandedProposalIds.contains(id) {
            expandedProposalIds.remove(id)
        } else {
            expandedProposalIds.insert(id)
        }
    }

    public func toggleJournalEntry(_ id: String) {
        if expandedJournalEntryIds.contains(id) {
            expandedJournalEntryIds.remove(id)
        } else {
            expandedJournalEntryIds.insert(id)
        }
    }

    public var filteredJournalEntries: [ErpJournalReport.Entry] {
        guard let entries = journal.value?.entries else { return [] }
        let company = journalCompanyFilter.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        let period = journalPeriodFilter.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        let query = journalSearchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()

        return entries.filter { entry in
            if !company.isEmpty && company != "ALL" && entry.company.uppercased() != company {
                return false
            }
            if !period.isEmpty && entry.period.uppercased() != period {
                return false
            }
            if !query.isEmpty {
                let headerHit = entry.id.lowercased().contains(query)
                    || entry.reference.lowercased().contains(query)
                    || entry.company.lowercased().contains(query)
                    || entry.postedBy.lowercased().contains(query)
                    || entry.period.lowercased().contains(query)
                    || entry.postingDate.lowercased().contains(query)
                if headerHit { return true }
                return entry.lines.contains { line in
                    line.account.lowercased().contains(query)
                        || line.accountName.lowercased().contains(query)
                        || line.memo.lowercased().contains(query)
                        || (line.partId?.lowercased().contains(query) ?? false)
                        || (line.wbs?.lowercased().contains(query) ?? false)
                        || (line.costCenter?.lowercased().contains(query) ?? false)
                        || (line.partnerCompany?.lowercased().contains(query) ?? false)
                }
            }
            return true
        }
    }

    // MARK: - Live FFI Loaders

    public func loadCurrentSection(refresh: Bool = false) async {
        switch section {
        case .overview:
            await loadOverview(refresh: refresh)
        case .configurator:
            await loadFamiliesIfNeeded(force: refresh)
        case .planning:
            await loadMrp()
        case .inventory:
            await loadLedger(refresh: refresh)
        case .journal:
            await loadJournal(refresh: refresh)
        case .auditCompliance:
            await loadAudit()
        case .copilotsDocs:
            await loadCopilots(refresh: refresh)
        case .engineeringChanges, .shopFloor, .warehouse, .salesAvailability, .fieldService:
            break
        }
    }

    public func loadOverview(refresh: Bool = false) async {
        if refresh || overview.value == nil { overview = .loading }
        do {
            var args: [String: JSONValue] = ["workspace": .string(workspacePath)]
            if refresh { args["refresh"] = .bool(true) }
            let reply: ErpOverview = try await requests.call("erp.overview", args)
            overview = .loaded(reply)
        } catch is CancellationError {
        } catch {
            overview = .failed(EngineError(error))
        }
    }

    public func loadLedger(refresh: Bool = false) async {
        if refresh || ledger.value == nil { ledger = .loading }
        do {
            var args: [String: JSONValue] = ["workspace": .string(workspacePath)]
            if refresh { args["refresh"] = .bool(true) }
            let reply: ErpLedgerReport = try await requests.call("erp.ledger", args)
            ledger = .loaded(reply)
            if selectedCompany == nil || !reply.companies.contains(where: { $0.company == selectedCompany }) {
                selectedCompany = reply.companies.first?.company
            }
        } catch is CancellationError {
        } catch {
            ledger = .failed(EngineError(error))
        }
    }

    public func loadMrp() async {
        if mrp.value == nil { mrp = .loading }
        do {
            let reply: ErpMrpReport = try await requests.call("erp.mrp", ["workspace": .string(workspacePath)])
            mrp = .loaded(reply)
            if selectedMd04Part == nil || !reply.md04Lists.contains(where: { $0.id == selectedMd04Part }) {
                selectedMd04Part = reply.md04Lists.first?.id
            }
        } catch is CancellationError {
        } catch {
            mrp = .failed(EngineError(error))
        }
    }

    /// Queries live `erp.journal` for ACDOCA entries + OB52 12-period close calendar.
    public func loadJournal(refresh: Bool = false) async {
        if refresh || journal.value == nil { journal = .loading }
        do {
            var args: [String: JSONValue] = [
                "workspace": .string(workspacePath),
                "limit": .number(250),
            ]
            let company = journalCompanyFilter.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
            if !company.isEmpty && company != "ALL" {
                args["company"] = .string(company)
            }
            let period = journalPeriodFilter.trimmingCharacters(in: .whitespacesAndNewlines)
            if !period.isEmpty {
                args["period"] = .string(period)
            }
            let query = journalSearchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
            if !query.isEmpty {
                args["q"] = .string(query)
            }
            let reply: ErpJournalReport = try await requests.call("erp.journal", args)
            journal = .loaded(reply)
        } catch is CancellationError {
        } catch {
            journal = .failed(EngineError(error))
        }
    }

    public func selectOb52Cell(company: String, period: String) async {
        if journalCompanyFilter.uppercased() == company.uppercased()
            && journalPeriodFilter.uppercased() == period.uppercased()
        {
            journalPeriodFilter = ""
        } else {
            journalCompanyFilter = company.uppercased()
            journalPeriodFilter = period
        }
        await loadJournal(refresh: false)
    }

    public func loadAudit() async {
        if audit.value == nil { audit = .loading }
        do {
            let reply: ErpAuditReport = try await requests.call("erp.audit", ["workspace": .string(workspacePath)])
            audit = .loaded(reply)
        } catch is CancellationError {
        } catch {
            audit = .failed(EngineError(error))
        }
    }

    public func loadCopilots(refresh: Bool = false, dryRunPreview: Bool? = nil) async {
        if refresh || copilots.value == nil { copilots = .loading }
        do {
            var args: [String: JSONValue] = ["workspace": .string(workspacePath)]
            if let dryRunPreview { args["dry_run_preview"] = .bool(dryRunPreview) }
            let reply: ErpCopilotsReport = try await requests.call("erp.copilots", args)
            copilots = .loaded(reply)
        } catch is CancellationError {
        } catch {
            copilots = .failed(EngineError(error))
        }
    }

    /// Commits a live Approve / Reject / Execute decision via `erp.copilot_decide` with strict Rust RBAC.
    @discardableResult
    public func decideCopilotProposal(
        id proposalId: String,
        decision: String,
        role: ErpRbacRole? = nil,
        reason: String? = nil
    ) async -> ErpCopilotDecideResult? {
        let effectiveRole = role ?? selectedRbacRole
        decidingProposalId = proposalId
        copilotDecisionFeedback = nil
        defer { decidingProposalId = nil }

        do {
            var args: [String: JSONValue] = [
                "workspace": .string(workspacePath),
                "proposal_id": .string(proposalId),
                "decision": .string(decision),
                "role": .string(effectiveRole.rawValue),
                "actor": .string("bomcad-native-\(effectiveRole.rawValue)"),
            ]
            if let reason, !reason.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                args["reason"] = .string(reason)
            }
            let reply: ErpCopilotDecideResult = try await requests.call("erp.copilot_decide", args)
            if let existing = copilots.value {
                copilots = .loaded(existing.replacing(proposal: reply.proposal, summary: reply.summary))
            }
            copilotDecisionFeedback = CopilotDecisionFeedback(
                proposalId: proposalId,
                isError: false,
                isForbidden: false,
                title: "\(reply.decision.capitalized) Committed to SQLite WAL",
                message: "Actor \(reply.actor) (\(reply.role)) committed \(reply.decision) on \(proposalId) · \(reply.eventsEmitted) event\(reply.eventsEmitted == 1 ? "" : "s") appended.",
                eventsEmitted: reply.eventsEmitted
            )
            return reply
        } catch is CancellationError {
            return nil
        } catch {
            let err = EngineError(error)
            let isForbidden = err.code == "forbidden"
            let message: String
            if isForbidden && effectiveRole == .agent {
                message = "RBAC Denied: Role::Agent cannot approve, reject, or execute its own proposals (\(err.message))"
            } else if isForbidden {
                message = "RBAC Denied (\(effectiveRole.displayName)): \(err.message)"
            } else {
                message = err.message
            }
            copilotDecisionFeedback = CopilotDecisionFeedback(
                proposalId: proposalId,
                isError: true,
                isForbidden: isForbidden,
                title: isForbidden ? "RBAC Guardrail Blocked Action" : "Decision Failed (\(err.code))",
                message: message,
                eventsEmitted: nil
            )
            return nil
        }
    }

    // MARK: - Material Master 360° (`erp.part_360`)

    public func openPart360(_ partId: String, pushHistory: Bool = true) {
        let trimmed = partId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        if pushHistory, let current = inspectedPartId, current.caseInsensitiveCompare(trimmed) != .orderedSame {
            part360History.append(current)
        }
        inspectedPartId = trimmed
        part360 = .loading
        Task { await loadPart360(trimmed) }
    }

    public func loadPart360(_ partId: String) async {
        part360 = .loading
        do {
            let reply: ErpPart360 = try await requests.call(
                "erp.part_360",
                [
                    "workspace": .string(workspacePath),
                    "part_id": .string(partId),
                ]
            )
            part360 = .loaded(reply)
        } catch is CancellationError {
        } catch {
            part360 = .failed(EngineError(error))
        }
    }

    public func closePart360() {
        inspectedPartId = nil
        part360History.removeAll()
    }

    public func navigateBackPart360() {
        guard let prev = part360History.popLast() else { return }
        openPart360(prev, pushHistory: false)
    }

    /// Builds the `ViewSpec` to open a Part 360° local `.mesh` (or parent assembly `.mesh`) on the Mac 3D stage.
    public static func stageViewSpec(for part: ErpPart360) -> ViewSpec? {
        guard let meshPath = part.effectiveMeshPath, !meshPath.isEmpty else { return nil }
        let title = part.isUsingParentMesh
            ? "\(part.partId) · \(part.parentMeshPartId ?? "Assembly")"
            : part.partId
        return ViewSpec(
            view: "3d",
            name: title,
            options: ["file": .string(meshPath)]
        )
    }

    @discardableResult
    public func exportPdf(
        kind: String,
        outPath: String? = nil,
        openInPreview: Bool = false,
        revealInFinder: Bool = false
    ) async -> ErpPdfExportResult? {
        exportingPdfKind = kind
        pdfExportError = nil
        defer { exportingPdfKind = nil }
        do {
            var args: [String: JSONValue] = [
                "workspace": .string(workspacePath),
                "kind": .string(kind),
            ]
            if let outPath { args["out_path"] = .string(outPath) }
            let reply: ErpPdfExportResult = try await requests.call("erp.export_pdf", args)
            lastExportedPdf = reply
            let fileURL = URL(fileURLWithPath: reply.path)
            if openInPreview {
                NSWorkspace.shared.open(fileURL)
            }
            if revealInFinder {
                NSWorkspace.shared.activateFileViewerSelecting([fileURL])
            }
            return reply
        } catch is CancellationError {
            return nil
        } catch {
            pdfExportError = EngineError(error).localizedDescription
            return nil
        }
    }

    public func loadFamiliesIfNeeded(force: Bool = false) async {
        if !force, let existing = families.value, !existing.isEmpty {
            if configuration == nil { await runConfigure() }
            return
        }
        families = .loading
        do {
            let reply: ErpFamiliesReply = try await requests.call("erp.families")
            families = .loaded(reply.families)
            if let family = reply.families.first(where: { $0.familyId == selectedFamilyId }) ?? reply.families.first {
                selectedFamilyId = family.familyId
                if selections.isEmpty {
                    applyInitialSelections(for: family)
                }
                await runConfigure()
            }
        } catch is CancellationError {
        } catch {
            families = .failed(EngineError(error))
        }
    }

    public func selectFamily(_ familyId: String) async {
        selectedFamilyId = familyId
        if let family = families.value?.first(where: { $0.familyId == familyId }) {
            applyInitialSelections(for: family)
            await runConfigure()
        }
    }

    public func applyPreset(_ preset: ErpProductFamily.Preset) async {
        selections = preset.selections
        await runConfigure()
    }

    public func updateSelection(_ name: String, value: JSONValue) async {
        selections[name] = value
        await runConfigure()
    }

    public func runConfigure() async {
        guard !selections.isEmpty else { return }
        isConfiguring = true
        defer { isConfiguring = false }
        do {
            let reply: ErpConfigureResult = try await requests.call(
                "erp.configure",
                [
                    "family_id": .string(selectedFamilyId),
                    "selections": .object(selections),
                    "workspace": .string(workspacePath),
                ]
            )
            configuration = .loaded(reply)
        } catch is CancellationError {
        } catch {
            configuration = .failed(EngineError(error))
        }
    }

    /// Builds the `ViewSpec` that opens a configured `.mesh` file directly on the Mac 3D stage.
    public static func stageViewSpec(for result: ErpConfigureResult) -> ViewSpec? {
        guard let meshPath = result.meshPath, !meshPath.isEmpty else { return nil }
        let tag = result.status == .verified ? "Verified" : "3D Clash"
        return ViewSpec(
            view: "3d",
            name: "\(result.familyId) · \(tag)",
            options: ["file": .string(meshPath)]
        )
    }

    private func applyInitialSelections(for family: ErpProductFamily) {
        if let firstPreset = family.presets.first {
            selections = firstPreset.selections
            return
        }
        var defaults: [String: JSONValue] = [:]
        for def in family.characteristics {
            if let d = def.default {
                defaults[def.name] = d
            } else if let first = def.options?.first {
                defaults[def.name] = first
            } else if let minVal = def.min {
                defaults[def.name] = minVal
            }
        }
        selections = defaults
    }
}

// MARK: - Operations

public struct OperationsSidebar: View {
    private let model: ErpWorkbenchModel

    public init(model: ErpWorkbenchModel) {
        self.model = model
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 1) {
                ForEach(ErpSection.allCases) { section in
                    if let heading = section.groupHeading {
                        Text(heading)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .padding(.leading, 10)
                            .padding(.top, 12)
                            .padding(.bottom, 3)
                            .accessibilityAddTraits(.isHeader)
                    }
                    SidebarDestination(title: section.title, systemImage: section.systemImage, selected: section == model.section) {
                        model.section = section
                    }
                    .accessibilityIdentifier("operations.\(section.rawValue)")
                }
            }
            .padding(.horizontal, 10)
            .padding(.bottom, 10)
        }
    }
}

public struct OperationsInspector: View {
    private let model: ErpWorkbenchModel

    public init(model: ErpWorkbenchModel) {
        self.model = model
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("Workspace").font(.headline)
                Text((model.workspacePath as NSString).abbreviatingWithTildeInPath)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                if let summary = model.overview.value {
                    Divider()
                    LabeledContent("Source", value: summary.modeDisplayName)
                    LabeledContent("Fiscal year", value: String(summary.fiscalYear))
                    LabeledContent("Events", value: summary.eventCount.formatted())
                    if !summary.companies.isEmpty {
                        Divider()
                        Text("Companies").font(.headline)
                        ForEach(summary.companies) { company in
                            VStack(alignment: .leading, spacing: 3) {
                                Text(company.legalName)
                                Text("\(company.code) · \(company.functionalCurrency)")
                                    .font(.callout)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(16)
        }
    }
}

public struct ErpWorkbenchView: View {
    private let tab: TabModel
    private let showsSidebar: Bool
    private let openWorkspace: (() -> Void)?
    @State private var privateCompany = false
    @State private var pageRevision = 0
    @State private var model: ErpWorkbenchModel
    @Environment(\.requests) private var environmentRequests
    @Environment(\.colorScheme) private var systemColorScheme

    public init(
        tab: TabModel, model: ErpWorkbenchModel? = nil, showsSidebar: Bool = false,
        openWorkspace: (() -> Void)? = nil
    ) {
        self.tab = tab
        self.showsSidebar = showsSidebar
        self.openWorkspace = openWorkspace
        _model = State(
            initialValue: model ?? ErpWorkbenchModel(
                workspacePath: tab.project.root,
                requests: .engine(tab.engine)
            ))
    }

    private var effectiveColorScheme: ColorScheme {
        model.appearance.colorScheme ?? systemColorScheme
    }

    public var body: some View {
        let theme = ErpTheme(scheme: effectiveColorScheme)
        let metrics = model.density.metrics

        VStack(spacing: 0) {
            headerBar(theme: theme, metrics: metrics)
            Divider()
            GeometryReader { pane in
                if model.needsLedgerIndex {
                    ContentUnavailableView {
                        Label("Open ledger", systemImage: "book.closed")
                    } description: {
                        Text("Bomcad needs to create an index and a checkpoints folder for the ledger in \(model.workspacePath). Your recorded events stay intact.")
                    } actions: {
                        Button("Create Index & Open") {
                            model.needsLedgerIndex = false
                        }
                        if let openWorkspace { Button("Open Another Workspace…", action: openWorkspace) }
                    }
                } else if model.showsSharedPage {
                    OperationsPage(model: model, dark: theme.isDark)
                        .id("\(model.section.route)-\(model.pageRole.rawValue)-\(model.historyCompany)-\(pageRevision)")
                } else {
                    ScrollView(.horizontal) {
                        sectionBody
                            .frame(width: max(pane.size.width, minimumPageWidth), height: pane.size.height)
                    }
                    .id(model.section)
                }
            }
            .background(theme.canvasBackground)
        }
        .background(theme.canvasBackground)
        .environment(\.erpMetrics, metrics)
        .preferredColorScheme(model.appearance.colorScheme)
        .task(id: "\(model.section.route)-\(model.showsSharedPage)-\(model.needsLedgerIndex)") {
            model.requests = environmentRequests ?? .engine(tab.engine)
            await loadSection()
        }
        .onProjectChanged(tab) { await loadSection(refresh: true) }
        .alert("Open this company in Books", isPresented: $privateCompany) {
            Button("OK", role: .cancel) {}
        } message: {
            Text("A private company folder cannot be opened as an Operations workspace.")
        }
        .sheet(
            isPresented: Binding(
                get: { model.inspectedPartId != nil },
                set: { if !$0 { model.closePart360() } }
            )
        ) {
            Part360InspectorSheet(tab: tab, model: model)
                .environment(\.erpMetrics, metrics)
                .preferredColorScheme(model.appearance.colorScheme)
        }
        .sheet(
            isPresented: Binding(
                get: { model.browserLaunchNotice != nil },
                set: { if !$0 { model.browserLaunchNotice = nil } }
            )
        ) {
            if let notice = model.browserLaunchNotice {
                BrowserLaunchSheet(url: notice.url, command: notice.command) {
                    await launchBrowser(port: notice.url.port ?? ErpBrowserLauncher.defaultPort)
                } dismiss: {
                    model.browserLaunchNotice = nil
                }
                .preferredColorScheme(model.appearance.colorScheme)
            }
        }
    }

    private func loadSection(refresh: Bool = false) async {
        guard !model.needsLedgerIndex else { return }
        if model.section != .overview, refresh || model.overview.value == nil {
            await model.loadOverview(refresh: refresh)
        }
        guard !Task.isCancelled else { return }
        if model.showsSharedPage {
            if model.section == .overview { await model.loadOverview(refresh: refresh) }
        } else {
            await model.loadCurrentSection(refresh: refresh)
        }
    }

    private func launchBrowser(port: Int = ErpBrowserLauncher.defaultPort) async {
        switch await ErpBrowserLauncher.openWorkbench(workspace: model.workspacePath, port: port, section: model.section) {
        case .opened:
            model.browserLaunchNotice = nil
        case .needsManualLaunch(let url, let command):
            model.browserLaunchNotice = (url, command)
        case .privateCompany:
            model.browserLaunchNotice = nil
            privateCompany = true
        }
    }

    /// Scroll wide tables within the content column when the inspector is open.
    private var minimumPageWidth: CGFloat {
        switch model.section {
        case .overview: model.overview.value?.companies.isEmpty == false ? 980 : 0
        case .configurator: 1080
        case .planning: model.mrp.value?.hasMrpData == true ? 840 : 0
        case .inventory: model.ledger.value?.companies.isEmpty == false ? 900 : 0
        case .journal: 1140
        case .auditCompliance, .copilotsDocs: 1100
        case .engineeringChanges, .shopFloor, .warehouse, .salesAvailability, .fieldService: 0
        }
    }

    private func headerBar(theme: ErpTheme, metrics: ErpMetrics) -> some View {
        VStack(alignment: .leading, spacing: 9) {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 12) {
                    heading
                    Spacer(minLength: 8)
                    tools
                }
                VStack(alignment: .leading, spacing: 8) {
                    heading
                    tools
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            if !model.needsLedgerIndex {
                if model.section.modes != nil {
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 8) {
                            modePicker
                            Spacer(minLength: 0)
                            pageOptions
                        }
                        VStack(alignment: .leading, spacing: 8) {
                            modePicker
                            pageOptions
                        }
                    }
                } else if model.showsSharedPage {
                    pageOptions
                }
            }
        }
        .padding(.horizontal, metrics.pagePadding)
        .padding(.vertical, 12)
        .background(theme.toolbarBackground)
    }

    @ViewBuilder private var modePicker: some View {
        if let modes = model.section.modes {
            Picker("View", selection: $model.showsSharedPage) {
                Text(modes.summary).tag(false)
                Text(modes.details).tag(true)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .fixedSize()
        }
    }

    @ViewBuilder private var pageOptions: some View {
        if model.showsSharedPage {
            if model.section == .overview {
                Picker("Event history", selection: $model.historyCompany) {
                    Text("All companies").tag("")
                    ForEach(model.overview.value?.companies ?? []) { company in
                        Text(company.code).tag(company.code)
                    }
                }
                .labelsHidden()
                .fixedSize()
            } else if model.section != .engineeringChanges && model.section != .auditCompliance {
                Picker("Role", selection: $model.pageRole) {
                    ForEach(ErpRbacRole.allCases.filter { $0 != .admin }) { role in
                        Text(role.displayName).tag(role)
                    }
                }
                .fixedSize()
                .help("Choose the role used for this workspace. Each change needs confirmation.")
            }
        }
    }

    @ViewBuilder private var heading: some View {
        if showsSidebar {
            Text(model.section.title).font(.title2.weight(.semibold)).fixedSize()
        } else {
            VStack(alignment: .leading, spacing: 3) {
                Picker("Operations section", selection: $model.section) {
                    ForEach(ErpSection.allCases) { section in
                        Label(section.title, systemImage: section.systemImage).tag(section)
                    }
                }
                .labelsHidden()
                .pickerStyle(.menu)
                .fixedSize()
                Text(model.overview.value?.workspaceName ?? tab.project.name)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(model.workspacePath)
            }
        }
    }

    private var tools: some View {
        HStack(spacing: 10) {
            Button("Open in Browser", systemImage: "globe") {
                Task { await launchBrowser() }
            }
            .help("Open this Operations workspace in your browser")
            .disabled(model.needsLedgerIndex)
            Button("Refresh", systemImage: "arrow.clockwise") {
                if model.showsSharedPage { pageRevision += 1 }
                Task { await loadSection(refresh: true) }
            }
            .labelStyle(.iconOnly)
            .help("Refresh this workspace")
            .disabled(model.needsLedgerIndex)
            Menu {
                Picker("Density", selection: $model.density) {
                    ForEach(ErpDensity.allCases) { density in Text(density.label).tag(density) }
                }
                Picker("Theme", selection: $model.appearance) {
                    ForEach(ErpAppearance.allCases) { appearance in Text(appearance.label).tag(appearance) }
                }
            } label: {
                Label("Display", systemImage: "slider.horizontal.3")
            }
            .labelStyle(.iconOnly)
            .fixedSize()
            .help("Density and theme")
        }
        .fixedSize()
    }

    @ViewBuilder private var sectionBody: some View {
        switch model.section {
        case .overview:
            OverviewSectionView(model: model, openWorkspace: openWorkspace)
        case .configurator:
            ConfiguratorSectionView(tab: tab, model: model)
        case .inventory:
            LedgerMrpSectionView(model: model, planning: false)
        case .planning:
            LedgerMrpSectionView(model: model, planning: true)
        case .journal:
            ScrollView {
                UniversalJournalSectionView(model: model)
                    .padding(model.metrics.pagePadding)
            }
        case .auditCompliance:
            AuditComplianceSectionView(model: model)
        case .copilotsDocs:
            CopilotsDocsSectionView(model: model)
        case .engineeringChanges, .shopFloor, .warehouse, .salesAvailability, .fieldService:
            EmptyView()
        }
    }
}

// MARK: - 1. Overview & Entities

private struct OverviewSectionView: View {
    let model: ErpWorkbenchModel
    let openWorkspace: (() -> Void)?
    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        switch model.overview {
        case .loading:
            Waiting("Reading the workspace…")
        case .failed(let error):
            FailureState("Couldn't open the workspace", error: error) {
                Task { await model.loadOverview(refresh: true) }
            }
        case .loaded(let ov) where ov.mode == "project_cad" && ov.eventCount == 0 && ov.companies.isEmpty
            && ov.mrp == nil && ov.sap == nil && ov.compliance.total == 0 && ov.phase2 == nil && ov.homesodamachine == nil:
            ContentUnavailableView {
                Label("No operations records", systemImage: "building.2")
            } description: {
                Text("“\(ov.workspaceName)” is a project folder. Open a workspace to see inventory, planning and journal entries.")
            } actions: {
                if let openWorkspace { Button("Open Workspace…", action: openWorkspace).buttonStyle(.borderedProminent) }
                Button("Open Configurator") { model.section = .configurator }
            }
        case .loaded(let ov):
            ScrollView {
                VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                    kpiStrip(ov)
                    if let p2 = ov.phase2 {
                        phase2OperationsCard(p2, theme: theme)
                    }
                    entitiesCard(ov, theme: theme)
                    if let cons = ov.consolidation {
                        consolidationCard(cons, theme: theme)
                    }
                    if let hsm = ov.homesodamachine {
                        homesodamachineCard(hsm, theme: theme)
                    }
                    if !ov.plants.isEmpty || ov.ecm.totalEcos > 0 {
                        plantsAndEcmCard(ov, theme: theme)
                    }
                }
                .padding(metrics.pagePadding)
                .padding(.bottom, metrics.density == .dense ? 12 : 24)
            }
        }
    }

    private func overviewGrid<Content: View>(
        items: Int, minWidth: CGFloat, @ViewBuilder content: () -> Content
    ) -> some View {
        let gap = metrics.kpiGridGap
        let cells = content()
        func grid(_ columns: Int) -> some View {
            LazyVGrid(
                columns: Array(repeating: GridItem(.flexible(), spacing: gap, alignment: .topLeading), count: columns),
                spacing: gap
            ) { cells }
            .frame(minWidth: CGFloat(columns) * minWidth + CGFloat(columns - 1) * gap)
        }
        return ViewThatFits(in: .horizontal) {
            grid(items)
            if items == 6 { grid(3) }
            grid(2)
            grid(1)
        }
    }

    private func kpiStrip(_ ov: ErpOverview) -> some View {
        overviewGrid(items: 6, minWidth: metrics.kpiMinWidth) {
            KpiCard(
                title: "Legal entities",
                value: "\(ov.companies.count)",
                subtitle: "\(ov.plants.count) plants · FY\(ov.fiscalYear)",
                tint: Palette.marine
            )
            KpiCard(
                title: "Events",
                value: ov.eventCount.formatted(),
                subtitle: ov.allLedgersReconciled ? "All GL variances 0.00" : "Variance detected",
                tint: ov.allLedgersReconciled ? Palette.pass : Palette.fail
            )
            KpiCard(
                title: "Consolidation",
                value: ov.consolidation.map { $0.isBalanced ? "Balanced" : "Unbalanced" } ?? "Single / Unposted",
                subtitle: ov.consolidation.map {
                    "\($0.balanceDifference) \($0.reportingCurrency) gap · \($0.eliminationsCount) eliminations"
                } ?? "Post multi-entity journals",
                tint: ov.consolidation?.isBalanced == true ? Palette.pass : .secondary
            )
            KpiCard(
                title: "MRP exceptions",
                value: ov.mrp.map { "\($0.exceptionsCount)" } ?? "—",
                subtitle: ov.mrp.map {
                    "\($0.plannedOrdersCount) planned · \($0.overloadedWorkCenters) overloads"
                } ?? "No MRP snapshot",
                tint: (ov.mrp?.exceptionsCount ?? 0) > 0 ? Palette.warning : Palette.pass
            )
            KpiCard(
                title: "SAP discrepancies",
                value: ov.sap.map { "\($0.totalAnomalies)" } ?? "0",
                subtitle: ov.sap.map {
                    "\($0.criticalCount) critical · \($0.rescuePlanCount) \($0.rescuePlanCount == 1 ? "rescue plan" : "rescue plans")"
                } ?? "No SAP extracts",
                tint: (ov.sap?.criticalCount ?? 0) > 0 ? Palette.fail : ((ov.sap?.totalAnomalies ?? 0) > 0 ? Palette.warning : Palette.pass)
            )
            KpiCard(
                title: "Statutory checks",
                value: ov.compliance.total > 0 ? "\(ov.compliance.passed)/\(ov.compliance.total) valid" : "0 Artifacts",
                subtitle: complianceSubtitle(ov.compliance),
                tint: ov.compliance.failed == 0 ? Palette.pass : Palette.fail
            )
        }
    }

    private func complianceSubtitle(_ comp: ErpOverview.ComplianceOverviewSummary) -> String {
        if comp.failed > 0 {
            return "\(comp.failed) failed validation"
        }
        let codes = comp.byJurisdiction.keys.sorted()
        if codes.isEmpty {
            return "US·DE·MX·FR·IT·BR·IN ready"
        }
        return "\(codes.joined(separator: "·")) verified"
    }

    private struct OperationHeading<Content: View>: View {
        @ViewBuilder let content: Content

        var body: some View {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 6) { content }
                    .fixedSize(horizontal: true, vertical: false)
                VStack(alignment: .leading, spacing: 4) { content }
            }
        }
    }

    private func phase2OperationsCard(_ p2: ErpOverview.Phase2OperationsSummary, theme: ErpTheme) -> some View {
        ErpCard(title: "Plant operations", systemImage: "gearshape.2.fill") {
            overviewGrid(items: 4, minWidth: metrics.density == .dense ? 210 : 240) {
                VStack(alignment: .leading, spacing: metrics.density == .dense ? 2 : 5) {
                    OperationHeading {
                        Label("Warehouse", systemImage: "shippingbox.fill")
                            .font(metrics.bodySemiboldFont)
                            .foregroundStyle(theme.primaryText)
                        BadgePill(
                            p2.wms.conservationVerified ? "Balanced" : "Idle",
                            tint: p2.wms.conservationVerified ? Palette.pass : .secondary
                        )
                    }
                    Text("\(p2.wms.occupiedBins) of \(p2.wms.binsCount) bins occupied · \(p2.wms.wavesCount) waves · \(p2.wms.handlingUnitsCount) handling units")
                        .font(metrics.captionFont)
                        .foregroundStyle(theme.secondaryText)
                    Text("\(p2.wms.eventCount) warehouse events")
                        .font(metrics.captionMonoFont)
                        .foregroundStyle(theme.secondaryText)
                }

                VStack(alignment: .leading, spacing: metrics.density == .dense ? 2 : 5) {
                    OperationHeading {
                        Label("Shop floor", systemImage: "cube.transparent.fill")
                            .font(metrics.bodySemiboldFont)
                            .foregroundStyle(theme.primaryText)
                        BadgePill(
                            p2.mes.stationsCount > 0 ? "\(p2.mes.stationsCount) stations" : "Standby",
                            tint: p2.mes.stationsCount > 0 ? Palette.marine : .secondary
                        )
                    }
                    Text("\(p2.mes.dispatchItemsCount) queued · \(p2.mes.executionsCount) \(p2.mes.executionsCount == 1 ? "run" : "runs") · \(p2.mes.genealogyLinksCount) trace links · \(p2.mes.frozenAsBuiltCount) as-built")
                        .font(metrics.captionFont)
                        .foregroundStyle(theme.secondaryText)
                    Text("\(p2.mes.eventCount) production events")
                        .font(metrics.captionMonoFont)
                        .foregroundStyle(theme.secondaryText)
                }

                VStack(alignment: .leading, spacing: metrics.density == .dense ? 2 : 5) {
                    OperationHeading {
                        Label("Maintenance", systemImage: "wrench.and.screwdriver.fill")
                            .font(metrics.bodySemiboldFont)
                            .foregroundStyle(theme.primaryText)
                        BadgePill(
                            p2.maintenance.activeBreakdownsCount > 0
                                ? "\(p2.maintenance.activeBreakdownsCount) Breakdown"
                                : (p2.maintenance.duePmOrdersCount > 0 ? "\(p2.maintenance.duePmOrdersCount) PM Due" : "Healthy"),
                            tint: p2.maintenance.activeBreakdownsCount > 0
                                ? Palette.fail
                                : (p2.maintenance.duePmOrdersCount > 0 ? Palette.warning : Palette.pass)
                        )
                    }
                    Text("\(p2.maintenance.equipmentCount) assets · \(p2.maintenance.pmPlansCount) PM plans · \(p2.maintenance.ordersCount) orders")
                        .font(metrics.captionFont)
                        .foregroundStyle(theme.secondaryText)
                    Text("\(p2.maintenance.eventCount) maintenance events")
                        .font(metrics.captionMonoFont)
                        .foregroundStyle(theme.secondaryText)
                }

                VStack(alignment: .leading, spacing: metrics.density == .dense ? 2 : 5) {
                    OperationHeading {
                        Label("Copilots", systemImage: "sparkles")
                            .font(metrics.bodySemiboldFont)
                            .foregroundStyle(theme.primaryText)
                        BadgePill(
                            "\(p2.docs.templatesAvailable) PDF templates",
                            tint: Palette.marine
                        )
                    }
                    Text("\(p2.copilots.pendingApproval) pending · \(p2.copilots.approved) approved · \(p2.copilots.executed) executed · \(p2.wire.filesCount) EDI/IDoc")
                        .font(metrics.captionFont)
                        .foregroundStyle(theme.secondaryText)
                    Button {
                        model.section = .copilotsDocs
                    } label: {
                        Label("Review requests and PDFs", systemImage: "arrow.right.circle")
                            .font(metrics.captionMediumFont)
                            .foregroundStyle(theme.accent)
                    }
                    .buttonStyle(.plain)
                    .pointerStyle(.link)
                }
            }
        }
    }

    private func entitiesCard(_ ov: ErpOverview, theme: ErpTheme) -> some View {
        ErpCard(title: "Company ledgers and reconciliation", systemImage: "building.columns") {
            if ov.companies.isEmpty {
                Text("No ledger entries have been posted in this workspace.")
                    .font(metrics.bodyFont)
                    .foregroundStyle(theme.secondaryText)
            } else {
                VStack(spacing: 0) {
                    ErpTableHeader {
                        Text("Entity").frame(width: 76, alignment: .leading)
                        Text("Legal Name").frame(maxWidth: .infinity, alignment: .leading)
                        Text("Origin").frame(width: 132, alignment: .leading)
                        Text("Stock Subledger").frame(width: 148, alignment: .trailing)
                        Text("GL 1300–1390").frame(width: 148, alignment: .trailing)
                        Text("Variance").frame(width: 100, alignment: .trailing)
                        Text("Events").frame(width: 68, alignment: .trailing)
                    }

                    ForEach(Array(ov.companies.enumerated()), id: \.element.id) { idx, co in
                        ErpTableRow(index: idx, isLast: idx == ov.companies.count - 1) {
                            HStack(spacing: 5) {
                                Text(co.code).font(metrics.monoSemiboldFont).foregroundStyle(theme.primaryText)
                                Text(co.countryIso2).font(metrics.captionFont).foregroundStyle(theme.secondaryText)
                            }
                            .frame(width: 76, alignment: .leading)

                            Text(co.legalName)
                                .font(metrics.bodyFont)
                                .foregroundStyle(theme.primaryText)
                                .lineLimit(1)
                                .frame(maxWidth: .infinity, alignment: .leading)

                            Text(co.originLabel)
                                .font(metrics.bodyFont)
                                .foregroundStyle(theme.secondaryText)
                                .frame(width: 132, alignment: .leading)

                            Text("\(formatDecimalString(co.stockValue)) \(co.functionalCurrency)")
                                .font(metrics.monoFont)
                                .numberRole()
                                .foregroundStyle(theme.primaryText)
                                .frame(width: 148, alignment: .trailing)

                            Text("\(formatDecimalString(co.glInventoryValue)) \(co.functionalCurrency)")
                                .font(metrics.monoFont)
                                .numberRole()
                                .foregroundStyle(theme.primaryText)
                                .frame(width: 148, alignment: .trailing)

                            HStack(spacing: 4) {
                                Image(systemName: co.isReconciled ? "checkmark.circle.fill" : "xmark.circle.fill")
                                    .foregroundStyle(co.isReconciled ? theme.pass : theme.fail)
                                Text(formatDecimalString(co.glVariance))
                                    .font(metrics.monoSemiboldFont)
                                    .numberRole()
                                    .foregroundStyle(co.isReconciled ? theme.pass : theme.fail)
                            }
                            .frame(width: 100, alignment: .trailing)

                            Text(co.eventCount.formatted())
                                .font(metrics.monoFont)
                                .numberRole()
                                .foregroundStyle(theme.secondaryText)
                                .frame(width: 68, alignment: .trailing)
                        }
                    }
                }
            }
        }
    }

    private func consolidationCard(_ cons: ErpOverview.ConsolidationSummary, theme: ErpTheme) -> some View {
        ErpCard(
            title: "Multi-Entity Consolidation (\(cons.reportingCurrency) · \(cons.from) → \(cons.to))",
            systemImage: "scale.3d"
        ) {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 155), spacing: metrics.kpiGridGap)], alignment: .leading, spacing: metrics.density == .dense ? 6 : 10) {
                    MetricReadout(label: "Revenue", value: "\(formatDecimalString(cons.totalRevenue)) \(cons.reportingCurrency)")
                    MetricReadout(label: "Net Income", value: "\(formatDecimalString(cons.netIncome)) \(cons.reportingCurrency)")
                    MetricReadout(label: "Assets", value: "\(formatDecimalString(cons.totalAssets)) \(cons.reportingCurrency)")
                    MetricReadout(label: "Liabilities", value: "\(formatDecimalString(cons.totalLiabilities)) \(cons.reportingCurrency)")
                    MetricReadout(label: "Equity", value: "\(formatDecimalString(cons.totalEquity)) \(cons.reportingCurrency)")
                    MetricReadout(label: "CTA (3200)", value: "\(formatDecimalString(cons.ctaTotal)) \(cons.reportingCurrency)")
                    MetricReadout(
                        label: "BS Variance",
                        value: "\(formatDecimalString(cons.balanceDifference)) \(cons.reportingCurrency)",
                        tint: cons.isBalanced ? Palette.pass : Palette.fail
                    )
                }

                if !cons.entities.isEmpty {
                    Divider().opacity(0.6)
                    VStack(spacing: 0) {
                        ErpTableHeader {
                            Text("Entity").frame(width: 72, alignment: .leading)
                            Text("Func. CCY").frame(width: 80, alignment: .leading)
                            Text("Avg FX").frame(width: 92, alignment: .trailing)
                            Text("Closing FX").frame(width: 92, alignment: .trailing)
                            Text("Translated Net Inc.").frame(maxWidth: .infinity, alignment: .trailing)
                            Text("Translated Assets").frame(maxWidth: .infinity, alignment: .trailing)
                            Text("Translated Liab.").frame(maxWidth: .infinity, alignment: .trailing)
                            Text("CTA Adj.").frame(width: 122, alignment: .trailing)
                        }

                        ForEach(Array(cons.entities.enumerated()), id: \.element.id) { idx, ent in
                            ErpTableRow(index: idx, isLast: idx == cons.entities.count - 1) {
                                Text(ent.company).font(metrics.monoSemiboldFont).foregroundStyle(theme.primaryText).frame(width: 72, alignment: .leading)
                                Text(ent.functionalCurrency).font(metrics.monoFont).foregroundStyle(theme.secondaryText).frame(width: 80, alignment: .leading)
                                Text(formatFxRate(ent.averageFxRate))
                                    .font(metrics.monoFont).numberRole().foregroundStyle(theme.secondaryText).lineLimit(1)
                                    .frame(width: 92, alignment: .trailing)
                                Text(formatFxRate(ent.closingFxRate))
                                    .font(metrics.monoFont).numberRole().foregroundStyle(theme.secondaryText).lineLimit(1)
                                    .frame(width: 92, alignment: .trailing)
                                Text(fmtGroupedMoney(ent.translatedNetIncome, currency: cons.reportingCurrency))
                                    .font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).lineLimit(1)
                                    .frame(maxWidth: .infinity, alignment: .trailing)
                                Text(fmtGroupedMoney(ent.translatedAssets, currency: cons.reportingCurrency))
                                    .font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).lineLimit(1)
                                    .frame(maxWidth: .infinity, alignment: .trailing)
                                Text(fmtGroupedMoney(ent.translatedLiabilities, currency: cons.reportingCurrency))
                                    .font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).lineLimit(1)
                                    .frame(maxWidth: .infinity, alignment: .trailing)
                                Text(fmtGroupedMoney(ent.ctaAdjustment, currency: cons.reportingCurrency))
                                    .font(metrics.monoFont).numberRole().foregroundStyle(theme.secondaryText).lineLimit(1)
                                    .frame(width: 122, alignment: .trailing)
                            }
                        }
                    }
                }
            }
        }
    }

    private func homesodamachineCard(_ hsm: ErpOverview.HsmOverviewSummary, theme: ErpTheme) -> some View {
        ErpCard(title: "Real-World Ledger Reconciliation — homesodamachine", systemImage: "checkmark.seal.fill") {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                HStack(spacing: Spacing.s) {
                    BadgePill(
                        hsm.isClean ? "Clean · Exact Cent Reconciled" : "\(hsm.discrepancies.count) Discrepancies",
                        tint: hsm.isClean ? Palette.pass : Palette.fail
                    )
                    BadgePill(
                        hsm.bomIsAcyclic ? "Acyclic BOM (depth \(hsm.bomMaxDepth))" : "BOM Cycle",
                        tint: hsm.bomIsAcyclic ? Palette.pass : Palette.fail
                    )
                    BadgePill(
                        "Spend Δ \(formatDecimalString(hsm.purchaseSpendDelta)) \(hsm.currency)",
                        tint: hsm.purchaseSpendDelta == "0.00" ? Palette.pass : Palette.fail
                    )
                    Spacer()
                    Text("\(hsm.eventsIngested.formatted()) events ingested")
                        .font(metrics.monoFont)
                        .numberRole()
                        .foregroundStyle(theme.secondaryText)
                }

                LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: metrics.kpiGridGap)], alignment: .leading, spacing: metrics.density == .dense ? 6 : 10) {
                    MetricReadout(label: "Parts Catalog", value: "\(hsm.partsTotal) parts (\(hsm.bomEdges) edges)")
                    MetricReadout(label: "Vendors / Orders", value: "\(hsm.vendorsTotal) / \(hsm.ordersTotal)")
                    MetricReadout(label: "Computed Spend", value: "\(formatDecimalString(hsm.purchaseSpendComputed)) \(hsm.currency)")
                    MetricReadout(label: "Declared Spend", value: "\(formatDecimalString(hsm.purchaseSpendDeclared)) \(hsm.currency)")
                    MetricReadout(label: "Stock Resources", value: "\(hsm.stockResourcesTotal)")
                    MetricReadout(label: "Labor Minutes", value: "\(formatDecimalString(hsm.laborTotalMinutes)) min")
                    MetricReadout(label: "Machine Time", value: "\(formatDecimalString(hsm.machineTimeDeclaredMinutes)) min")
                    MetricReadout(label: "Fitted Checks", value: "\(hsm.fittedChecksTotal)")
                }

                if !hsm.discrepancies.isEmpty {
                    VStack(alignment: .leading, spacing: Spacing.xs) {
                        ForEach(hsm.discrepancies, id: \.self) { line in
                            Label(line, systemImage: "exclamationmark.triangle.fill")
                                .font(metrics.bodyFont)
                                .foregroundStyle(theme.fail)
                        }
                    }
                }
            }
        }
    }

    private func plantsAndEcmCard(_ ov: ErpOverview, theme: ErpTheme) -> some View {
        ErpCard(title: "Global Manufacturing Footprint & Engineering Change Impact", systemImage: "globe.americas") {
            HStack(alignment: .top, spacing: metrics.cardPadding) {
                if !ov.plants.isEmpty {
                    LazyVGrid(
                        columns: [GridItem(.adaptive(minimum: 220), spacing: metrics.kpiGridGap, alignment: .topLeading)],
                        alignment: .leading,
                        spacing: metrics.kpiGridGap
                    ) {
                        ForEach(ov.plants) { plant in
                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 6) {
                                    Text(plant.id)
                                        .font(metrics.monoSemiboldFont)
                                        .foregroundStyle(theme.primaryText)
                                        .lineLimit(1)
                                    BadgePill(plant.company, tint: Palette.marine)
                                    Text("\(plant.city), \(plant.countryIso2)")
                                        .font(metrics.captionFont)
                                        .foregroundStyle(theme.secondaryText)
                                        .lineLimit(1)
                                }
                                Text(plant.name)
                                    .font(metrics.captionFont)
                                    .foregroundStyle(theme.secondaryText)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            .frame(maxWidth: .infinity, alignment: .topLeading)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }

                if ov.ecm.totalEcos > 0 {
                    Divider()
                        .frame(height: 36)
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Active ECO Blast Radius")
                            .font(metrics.captionFont)
                            .foregroundStyle(theme.secondaryText)
                        HStack(spacing: Spacing.s) {
                            Text("\(ov.ecm.totalEcos) ECO · \(ov.ecm.blastReports) report\(ov.ecm.blastReports == 1 ? "" : "s")")
                                .font(metrics.bodySemiboldFont)
                                .foregroundStyle(theme.primaryText)
                                .lineLimit(1)
                            BadgePill("\(fmtGroupedMoney(ov.ecm.totalFinancialImpact, currency: "USD")) exposure", tint: Palette.warning)
                        }
                    }
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }
}

// MARK: - 2. Live 3D Variant CPQ

private struct ConfiguratorSectionView: View {
    let tab: TabModel
    let model: ErpWorkbenchModel
    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        switch model.families {
        case .loading:
            Waiting("Loading configurable product models…")
        case .failed(let error):
            FailureState("Couldn't load product families", error: error) {
                Task { await model.loadFamiliesIfNeeded(force: true) }
            }
        case .loaded(let families):
            HSplitView {
                configurationControls(families, theme: theme)
                    .frame(minWidth: 300, idealWidth: 340, maxWidth: 410)
                configurationResults(theme: theme)
                    .frame(minWidth: 440, maxWidth: .infinity)
            }
        }
    }

    private func configurationControls(_ families: [ErpProductFamily], theme: ErpTheme) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                VStack(alignment: .leading, spacing: metrics.density == .dense ? 6 : 10) {
                    Text("Product Family")
                        .font(metrics.headlineFont)
                        .foregroundStyle(theme.primaryText)
                    Picker(
                        "Product Family",
                        selection: Binding(
                            get: { model.selectedFamilyId },
                            set: { next in Task { await model.selectFamily(next) } }
                        )
                    ) {
                        ForEach(families) { fam in
                            Text("\(fam.familyId) — \(fam.name)").tag(fam.familyId)
                        }
                    }
                    .labelsHidden()

                    if let family = model.selectedFamily {
                        Text(family.description)
                            .font(metrics.bodyFont)
                            .foregroundStyle(theme.secondaryText)

                        if !family.presets.isEmpty {
                            VStack(alignment: .leading, spacing: metrics.density == .dense ? 4 : 6) {
                                Text("Quick Presets")
                                    .font(metrics.columnHeaderFont)
                                    .foregroundStyle(theme.secondaryText)
                                ForEach(family.presets) { preset in
                                    let isActive = preset.selections == model.selections
                                    let isClash = preset.id.contains("clash")
                                    Button {
                                        Task { await model.applyPreset(preset) }
                                    } label: {
                                        HStack(spacing: 6) {
                                            Image(systemName: isClash ? "exclamationmark.triangle.fill" : "checkmark.seal.fill")
                                                .foregroundStyle(isClash ? theme.fail : theme.pass)
                                            Text(preset.label)
                                                .font(isActive ? metrics.bodySemiboldFont : metrics.bodyFont)
                                                .foregroundStyle(theme.primaryText)
                                                .lineLimit(1)
                                            Spacer()
                                            if isActive {
                                                Image(systemName: "checkmark")
                                                    .font(.caption.weight(.bold))
                                                    .foregroundStyle(theme.accent)
                                            }
                                        }
                                        .padding(.horizontal, 10)
                                        .padding(.vertical, metrics.density == .dense ? 5 : 7)
                                        .frame(maxWidth: .infinity)
                                        .background(
                                            isActive ? theme.accent.opacity(theme.isDark ? 0.18 : 0.12) : theme.cardBackground,
                                            in: .rect(cornerRadius: 7)
                                        )
                                        .overlay(
                                            RoundedRectangle(cornerRadius: 7)
                                                .strokeBorder(isActive ? theme.accent : theme.cardBorder, lineWidth: isActive ? 1.25 : 1)
                                        )
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                            .padding(.top, Spacing.xs)
                        }
                    }
                }

                Divider()

                if let family = model.selectedFamily {
                    VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                        Text("Characteristics")
                            .font(metrics.headlineFont)
                            .foregroundStyle(theme.primaryText)

                        ForEach(family.characteristics) { def in
                            characteristicControl(def, theme: theme)
                        }
                    }
                }
            }
            .padding(metrics.pagePadding)
        }
        .background(theme.sidebarBackground)
    }

    @ViewBuilder
    private func characteristicControl(_ def: ErpProductFamily.CharacteristicDef, theme: ErpTheme) -> some View {
        VStack(alignment: .leading, spacing: metrics.density == .dense ? 3 : 5) {
            HStack {
                Text(def.label)
                    .font(metrics.bodyMediumFont)
                    .foregroundStyle(theme.primaryText)
                Spacer()
                if let unit = def.unit, !unit.isEmpty {
                    Text(unit)
                        .font(metrics.captionFont)
                        .foregroundStyle(theme.secondaryText)
                }
            }

            if let options = def.options, !options.isEmpty {
                let current = model.selections[def.name] ?? def.default ?? options[0]
                let picker = Picker(
                    def.label,
                    selection: Binding(
                        get: { current },
                        set: { val in Task { await model.updateSelection(def.name, value: val) } }
                    )
                ) {
                    ForEach(options, id: \.self) { opt in
                        Text(displayValue(opt, unit: def.unit)).tag(opt)
                    }
                }
                .labelsHidden()
                if options.count <= 4 {
                    picker.pickerStyle(.segmented)
                } else {
                    picker.pickerStyle(.menu)
                }
            } else if def.kind == "int_range", let minV = def.min?.number, let maxV = def.max?.number {
                let stepV = def.step?.number ?? 1
                let current = model.selections[def.name]?.number ?? def.default?.number ?? minV
                HStack(spacing: Spacing.s) {
                    Slider(
                        value: Binding(
                            get: { current },
                            set: { raw in
                                let snapped = (raw / stepV).rounded() * stepV
                                Task { await model.updateSelection(def.name, value: .number(snapped)) }
                            }
                        ),
                        in: minV...maxV,
                        step: stepV
                    )
                    Text("\(Int(current))\(def.unit.map { " \($0)" } ?? "")")
                        .font(metrics.monoFont)
                        .numberRole()
                        .foregroundStyle(theme.primaryText)
                        .frame(width: 64, alignment: .trailing)
                }
            }
        }
    }

    @ViewBuilder
    private func configurationResults(theme: ErpTheme) -> some View {
        switch model.configuration {
        case nil:
            Waiting("Running live constraint solver & 3D fit proof…")
        case .loading:
            Waiting("Building 3D geometry & running bomcad-fit…")
        case .failed(let error):
            FailureState("Configuration failed", error: error) {
                Task { await model.runConfigure() }
            }
        case .loaded(let res):
            ScrollView {
                VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                    verdictBanner(res, theme: theme)
                    if !res.constraintViolations.isEmpty {
                        constraintViolationsCard(res.constraintViolations, theme: theme)
                    }
                    if !res.violations.isEmpty {
                        geometryViolationsCard(res.violations, theme: theme)
                    }
                    if res.status != .invalidConstraints {
                        pricingStrip(res)
                        fitChecksCard(res.fitResults, theme: theme)
                        explodedBomCard(res, theme: theme)
                        routingCard(res.routing, theme: theme)
                    }
                }
                .padding(metrics.pagePadding)
            }
            .overlay(alignment: .topTrailing) {
                if model.isConfiguring {
                    ProgressView()
                        .controlSize(.small)
                        .padding(Spacing.m)
                }
            }
        }
    }

    private func verdictBanner(_ res: ErpConfigureResult, theme: ErpTheme) -> some View {
        let tint: Color = switch res.status {
        case .verified: theme.pass
        case .blockedByGeometry: theme.fail
        case .invalidConstraints: theme.warning
        }
        let icon: String = switch res.status {
        case .verified: "checkmark.seal.fill"
        case .blockedByGeometry: "xmark.octagon.fill"
        case .invalidConstraints: "exclamationmark.triangle.fill"
        }

        return HStack(spacing: metrics.cardInnerSpacing) {
            Image(systemName: icon)
                .font(.system(size: metrics.density == .dense ? 22 : 26))
                .foregroundStyle(tint)

            VStack(alignment: .leading, spacing: 3) {
                Text(res.status.title)
                    .font(metrics.headlineFont)
                    .foregroundStyle(tint)
                HStack(spacing: Spacing.m) {
                    if let minGap = res.minClearanceMm {
                        Text("Min Clearance: \(String(format: "%.2f", minGap)) mm")
                            .font(metrics.monoFont)
                            .numberRole()
                            .foregroundStyle(theme.primaryText)
                    }
                    if res.maxInterferenceMm3 > 0 {
                        Text("Interference: \(String(format: "%.1f", res.maxInterferenceMm3)) mm³")
                            .font(metrics.monoSemiboldFont)
                            .numberRole()
                            .foregroundStyle(theme.fail)
                    }
                    if !res.solidNames.isEmpty {
                        Text("\(res.solidNames.count) 3D solids")
                            .font(metrics.bodyFont)
                            .foregroundStyle(theme.secondaryText)
                    }
                }
            }

            Spacer()

            if let stageView = ErpWorkbenchModel.stageViewSpec(for: res) {
                HStack(spacing: Spacing.s) {
                    Button {
                        tab.show(stageView)
                    } label: {
                        Label("Open in 3D Stage", systemImage: "cube.fill")
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .accent, prominent: true))

                    Button {
                        tab.openTab(stageView)
                    } label: {
                        Label("New Tab", systemImage: "plus.square.on.square")
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .neutral, prominent: false))
                }
            }
        }
        .padding(metrics.cardPadding)
        .background(tint.opacity(theme.isDark ? 0.14 : 0.09), in: .rect(cornerRadius: metrics.cardCornerRadius))
        .overlay(
            RoundedRectangle(cornerRadius: metrics.cardCornerRadius)
                .strokeBorder(tint.opacity(theme.isDark ? 0.42 : 0.34), lineWidth: 1)
        )
    }

    private func constraintViolationsCard(_ list: [ErpConfigureResult.ConstraintViolation], theme: ErpTheme) -> some View {
        ErpCard(title: "Declarative Constraint Violations", systemImage: "exclamationmark.triangle") {
            VStack(alignment: .leading, spacing: metrics.listItemSpacing) {
                ForEach(list) { v in
                    HStack(alignment: .top, spacing: Spacing.s) {
                        BadgePill(v.ruleId, tint: Palette.warning)
                        Text(v.explanation)
                            .font(metrics.bodyFont)
                            .foregroundStyle(theme.primaryText)
                    }
                }
            }
        }
    }

    private func geometryViolationsCard(_ list: [ErpConfigureResult.GeometryViolation], theme: ErpTheme) -> some View {
        ErpCard(title: "3D Geometry Clash Diagnostics (bomcad-fit)", systemImage: "exclamationmark.octagon") {
            VStack(alignment: .leading, spacing: metrics.listItemSpacing) {
                ForEach(list) { v in
                    VStack(alignment: .leading, spacing: Spacing.xs) {
                        HStack {
                            Text(v.name).font(metrics.bodySemiboldFont).foregroundStyle(theme.primaryText)
                            Spacer()
                            BadgePill(
                                String(format: "Gap %.2f mm · %.1f mm³", v.gapMm, v.interferenceMm3),
                                tint: Palette.fail
                            )
                        }
                        Text(v.summary)
                            .font(metrics.bodyFont)
                            .foregroundStyle(theme.secondaryText)
                        Label(v.recommendation, systemImage: "lightbulb.fill")
                            .font(metrics.bodyMediumFont)
                            .foregroundStyle(theme.accent)
                    }
                    if v.id != list.last?.id { Divider().opacity(0.6) }
                }
            }
        }
    }

    private func pricingStrip(_ res: ErpConfigureResult) -> some View {
        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: metrics.kpiGridGap), count: 4), spacing: metrics.kpiGridGap) {
            KpiCard(title: "Selling Price", value: "\(formatDecimalString(res.sellingPrice)) \(res.currency)", subtitle: "Margin \(res.marginPct)%", tint: Palette.marine)
            KpiCard(title: "Unit Cost", value: "\(formatDecimalString(res.unitCost)) \(res.currency)", subtitle: "Mat \(formatDecimalString(res.materialCost)) + Conv \(formatDecimalString(res.conversionCost))", tint: .secondary)
            KpiCard(title: "Gross Margin", value: "\(formatDecimalString(res.grossMargin)) \(res.currency)", subtitle: "\(res.bom.count) BOM lines", tint: Palette.pass)
            KpiCard(title: "Total Lead Time", value: "\(res.leadDays) days", subtitle: "Shop \(res.shopLeadDays)d · Proc \(res.procurementLeadDays)d", tint: .secondary)
        }
    }

    private func fitChecksCard(_ checks: [ErpConfigureResult.FitCheckResult], theme: ErpTheme) -> some View {
        ErpCard(title: "Live 3D Fit & Clearance Proof (\(checks.count) pairs)", systemImage: "ruler") {
            VStack(spacing: 0) {
                ErpTableHeader {
                    Text("Check").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Solids").frame(width: 268, alignment: .leading)
                    Text("Measured").frame(width: 88, alignment: .trailing)
                    Text("Target").frame(width: 78, alignment: .trailing)
                    Text("Status").frame(width: 70, alignment: .trailing)
                }

                ForEach(Array(checks.enumerated()), id: \.element.id) { idx, c in
                    ErpTableRow(index: idx, isLast: idx == checks.count - 1) {
                        Text(c.name)
                            .font(metrics.bodyFont)
                            .foregroundStyle(theme.primaryText)
                            .lineLimit(1)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Text("\(c.sideA.joined(separator: ",")) ↔ \(c.sideB.joined(separator: ","))")
                            .font(metrics.captionMonoFont)
                            .foregroundStyle(theme.secondaryText)
                            .lineLimit(1)
                            .frame(width: 268, alignment: .leading)
                        Text(String(format: "%.2f mm", c.gapMm))
                            .font(metrics.monoSemiboldFont)
                            .numberRole()
                            .foregroundStyle(c.passed ? theme.primaryText : theme.fail)
                            .frame(width: 88, alignment: .trailing)
                        Text(String(format: "≥ %.1f mm", c.targetMinGapMm))
                            .font(metrics.monoFont)
                            .numberRole()
                            .foregroundStyle(theme.secondaryText)
                            .frame(width: 78, alignment: .trailing)
                        HStack(spacing: 4) {
                            Image(systemName: c.passed ? "checkmark.circle.fill" : "xmark.circle.fill")
                                .foregroundStyle(c.passed ? theme.pass : theme.fail)
                            Text(c.passed ? "Pass" : "Fail")
                                .font(metrics.bodyMediumFont)
                                .foregroundStyle(c.passed ? theme.pass : theme.fail)
                        }
                        .frame(width: 70, alignment: .trailing)
                    }
                }
            }
        }
    }

    private func explodedBomCard(_ res: ErpConfigureResult, theme: ErpTheme) -> some View {
        ErpCard(title: "Exploded Variant BOM (\(res.bom.count) lines · Click Part ID for Material 360°)", systemImage: "list.bullet.indent") {
            VStack(spacing: 0) {
                ErpTableHeader {
                    Text("#").frame(width: 34, alignment: .leading)
                    Text("Part ID").frame(width: 168, alignment: .leading)
                    Text("Description").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Qty").frame(width: 74, alignment: .trailing)
                    Text("Extended").frame(width: 112, alignment: .trailing)
                    Text("Lead").frame(width: 52, alignment: .trailing)
                }

                ForEach(Array(res.bom.enumerated()), id: \.element.id) { idx, line in
                    ErpTableRow(index: idx, isLast: idx == res.bom.count - 1) {
                        Text("\(line.itemNo)")
                            .font(metrics.monoFont).numberRole().foregroundStyle(theme.secondaryText)
                            .frame(width: 34, alignment: .leading)
                        PartIdLinkButton(partId: line.partId) {
                            model.openPart360(line.partId)
                        }
                        .frame(width: 168, alignment: .leading)
                        Text(line.description)
                            .font(metrics.bodyFont).foregroundStyle(theme.primaryText).lineLimit(1)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Text("\(line.qty) \(line.unit)")
                            .font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText)
                            .frame(width: 74, alignment: .trailing)
                        Text("\(formatDecimalString(line.extendedCost)) \(line.currency)")
                            .font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText)
                            .frame(width: 112, alignment: .trailing)
                        Text("\(line.leadTimeDays)d")
                            .font(metrics.monoFont).numberRole().foregroundStyle(theme.secondaryText)
                            .frame(width: 52, alignment: .trailing)
                    }
                }
            }
        }
    }

    private func routingCard(_ ops: [ErpConfigureResult.RoutingOp], theme: ErpTheme) -> some View {
        ErpCard(title: "Variant Shop Routing (\(ops.count) operations)", systemImage: "gearshape.2") {
            VStack(spacing: 0) {
                ErpTableHeader {
                    Text("Seq").frame(width: 44, alignment: .leading)
                    Text("Work Center").frame(width: 118, alignment: .leading)
                    Text("Operation").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Setup").frame(width: 74, alignment: .trailing)
                    Text("Run").frame(width: 74, alignment: .trailing)
                }

                ForEach(Array(ops.enumerated()), id: \.element.id) { idx, op in
                    ErpTableRow(index: idx, isLast: idx == ops.count - 1) {
                        Text("\(op.seq)").font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 44, alignment: .leading)
                        Text(op.workCenterId).font(metrics.monoFont).foregroundStyle(theme.secondaryText).frame(width: 118, alignment: .leading)
                        Text(op.description).font(metrics.bodyFont).foregroundStyle(theme.primaryText).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                        Text("\(op.setupMinutes) m").font(metrics.monoFont).numberRole().foregroundStyle(theme.secondaryText).frame(width: 74, alignment: .trailing)
                        Text("\(op.runMinutes) m").font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 74, alignment: .trailing)
                    }
                }
            }
        }
    }

    private func displayValue(_ val: JSONValue, unit: String?) -> String {
        let base: String = switch val {
        case .string(let s): s
        case .number(let n): n.rounded() == n ? "\(Int(n))" : "\(n)"
        case .bool(let b): b ? "Yes" : "No"
        default: ""
        }
        guard let unit, !unit.isEmpty, val.number != nil else { return base }
        return "\(base) \(unit)"
    }
}

// MARK: - 3. Ledger & MRP (MD04) + Universal Journal (ACDOCA) & OB52

private struct LedgerMrpSectionView: View {
    let model: ErpWorkbenchModel
    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    let planning: Bool

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        ScrollView {
            Group {
                if planning {
                    mrpSection(theme: theme)
                } else {
                    ledgerSection(theme: theme)
                }
            }
            .padding(metrics.pagePadding)
        }
    }

    @ViewBuilder
    private func ledgerSection(theme: ErpTheme) -> some View {
        switch model.ledger {
        case .loading:
            ErpCard(title: "Stock Ledger & GL Reconciliation", systemImage: "tray.2") {
                ProgressView("Projecting stock ledger…")
            }
        case .failed(let error):
            FailureState("Couldn't project stock ledger", error: error) {
                Task { await model.loadLedger(refresh: true) }
            }
        case .loaded(let report):
            ErpCard(title: "Stock ledger and reconciliation", systemImage: "tray.2") {
                if report.companies.isEmpty {
                    Text("No stock movements posted in this workspace.")
                        .font(metrics.bodyFont)
                        .foregroundStyle(theme.secondaryText)
                } else {
                    VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                        HStack {
                            Picker(
                                "Company",
                                selection: Binding(
                                    get: { model.selectedCompany ?? report.companies[0].company },
                                    set: { model.selectedCompany = $0 }
                                )
                            ) {
                                ForEach(report.companies) { co in
                                    Text("\(co.company) · \(co.legalName) (\(co.currency))").tag(co.company)
                                }
                            }
                            .frame(maxWidth: 380)

                            Spacer()

                            BadgePill(
                                report.allReconciled ? "All Entities GL Variance 0.00" : "GL Variance Alert",
                                tint: report.allReconciled ? Palette.pass : Palette.fail
                            )
                        }

                        if let co = model.activeCompanyLedger {
                            let rec = co.reconciliation
                            LazyVGrid(columns: [GridItem(.adaptive(minimum: 132), spacing: metrics.kpiGridGap)], spacing: metrics.density == .dense ? 6 : 10) {
                                MetricReadout(label: "Subledger Total", value: fmtGroupedMoney(rec.subledgerTotalValue, currency: co.currency))
                                MetricReadout(label: "GL 1300 Raw", value: fmtGroupedMoney(rec.glRaw1300))
                                MetricReadout(label: "GL 1310 WIP", value: fmtGroupedMoney(rec.glWip1310))
                                MetricReadout(label: "GL 1320 FG", value: fmtGroupedMoney(rec.glFg1320))
                                MetricReadout(label: "GL 1330 Q-Stock", value: fmtGroupedMoney(rec.glQStock1330))
                                MetricReadout(label: "GL 1340 Quar.", value: fmtGroupedMoney(rec.glQuarantine1340))
                                MetricReadout(label: "GL 1390 Transit", value: fmtGroupedMoney(rec.glInTransit1390))
                                MetricReadout(
                                    label: "GL Variance",
                                    value: fmtGroupedMoney(rec.difference),
                                    tint: rec.isReconciled ? Palette.pass : Palette.fail
                                )
                            }

                            Divider().opacity(0.6)

                            HStack(spacing: metrics.density == .dense ? 14 : 22) {
                                MetricReadout(label: "Unrestricted", value: formatDecimalString(co.bucketTotals.unrestrictedQty))
                                MetricReadout(label: "Reserved", value: formatDecimalString(co.bucketTotals.reservedQty))
                                MetricReadout(label: "Available", value: formatDecimalString(co.bucketTotals.availableQty))
                                MetricReadout(label: "Q-Stock (ETO)", value: formatDecimalString(co.bucketTotals.qStockQty))
                                MetricReadout(label: "Quarantine", value: formatDecimalString(co.bucketTotals.quarantineQty))
                                MetricReadout(label: "In-Transit", value: formatDecimalString(co.bucketTotals.inTransitQty))
                            }

                            if !co.positions.isEmpty {
                                Divider().opacity(0.6)
                                let rows = Array(co.positions.prefix(40))
                                VStack(spacing: 0) {
                                    ErpTableHeader {
                                        Text("Part (360°)").frame(maxWidth: .infinity, alignment: .leading)
                                        Text("Plant / Loc").frame(width: 124, alignment: .leading)
                                        Text("Bucket").frame(width: 162, alignment: .leading)
                                        Text("On-Hand").frame(width: 82, alignment: .trailing)
                                        Text("Avail").frame(width: 78, alignment: .trailing)
                                        Text("Valuation").frame(width: 136, alignment: .trailing)
                                    }

                                    ForEach(Array(rows.enumerated()), id: \.element.id) { idx, pos in
                                        let bucketInfo = formatStockBucket(pos.bucket)
                                        ErpTableRow(index: idx, isLast: idx == rows.count - 1) {
                                            PartIdLinkButton(partId: pos.partId) {
                                                model.openPart360(pos.partId)
                                            }
                                            .frame(maxWidth: .infinity, alignment: .leading)

                                            Text("\(pos.plant)/\(pos.storageLocation)")
                                                .font(metrics.monoFont)
                                                .foregroundStyle(theme.secondaryText)
                                                .frame(width: 124, alignment: .leading)

                                            HStack(spacing: 4) {
                                                BadgePill(bucketInfo.label, tint: bucketInfo.tint)
                                                if let wbs = pos.wbsId ?? bucketInfo.wbs, !wbs.isEmpty {
                                                    Text(wbs)
                                                        .font(metrics.captionMonoFont)
                                                        .foregroundStyle(theme.secondaryText)
                                                        .lineLimit(1)
                                                }
                                            }
                                            .frame(width: 162, alignment: .leading)

                                            Text("\(formatDecimalString(pos.onHand)) \(pos.unit)")
                                                .font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText)
                                                .frame(width: 82, alignment: .trailing)

                                            Text(formatDecimalString(pos.available))
                                                .font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText)
                                                .frame(width: 78, alignment: .trailing)

                                            Text(fmtGroupedMoney(pos.totalValue, currency: pos.currency))
                                                .font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText)
                                                .lineLimit(1)
                                                .frame(width: 136, alignment: .trailing)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func mrpSection(theme: ErpTheme) -> some View {
        switch model.mrp {
        case .loading:
            ErpCard(title: "Time-Phased MRP (MD04) & Finite-Capacity APS", systemImage: "calendar.badge.clock") {
                ProgressView("Running live MRP & APS…")
            }
        case .failed(let error):
            FailureState("Couldn't run MRP", error: error) {
                Task { await model.loadMrp() }
            }
        case .loaded(let report):
            ErpCard(title: "Time-Phased MRP (MD04) & Finite-Capacity APS", systemImage: "calendar.badge.clock") {
                if !report.hasMrpData {
                    Text("This workspace has no supply and demand plan.")
                        .font(metrics.bodyFont)
                        .foregroundStyle(theme.secondaryText)
                } else {
                    VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                        HStack(spacing: metrics.density == .dense ? 16 : 24) {
                            MetricReadout(label: "Planning Date", value: report.planningDate)
                            MetricReadout(label: "Planned Orders", value: "\(report.plannedOrders.count)")
                            MetricReadout(label: "Planned Spend", value: fmtGroupedMoney(report.totalPlannedSpend))
                            MetricReadout(
                                label: "Exceptions",
                                value: "\(report.exceptions.count)",
                                tint: report.exceptions.isEmpty ? Palette.pass : Palette.warning
                            )
                        }

                        if !report.workCenterLoads.isEmpty {
                            Divider().opacity(0.6)
                            Text("APS Finite-Capacity Work Center Load")
                                .font(metrics.bodySemiboldFont)
                                .foregroundStyle(theme.primaryText)
                            ForEach(report.workCenterLoads) { wc in
                                let peakPct = Double(wc.peakFiniteLoadPct) ?? (wc.peakLoadFraction * 100.0)
                                let isHighLoad = peakPct >= 90.0
                                let barTint = theme.resolve(
                                    workCenterLoadTint(
                                        peakFiniteLoadPct: wc.peakFiniteLoadPct,
                                        overloadedDays: wc.overloadedDays
                                    )
                                )
                                VStack(alignment: .leading, spacing: metrics.density == .dense ? 3 : 5) {
                                    HStack(spacing: Spacing.s) {
                                        Text("\(wc.workCenterId) — \(wc.name)")
                                            .font(metrics.bodyMediumFont)
                                            .foregroundStyle(theme.primaryText)
                                        Spacer()
                                        Text("Peak \(wc.peakFiniteLoadPct)% · Avg \(wc.avgFiniteUtilizationPct)%")
                                            .font(isHighLoad || wc.overloadedDays > 0 ? metrics.monoSemiboldFont : metrics.monoFont)
                                            .numberRole()
                                            .foregroundStyle(
                                                wc.overloadedDays > 0
                                                    ? theme.fail
                                                    : (isHighLoad ? theme.warning : theme.secondaryText)
                                            )
                                        if wc.overloadedDays > 0 {
                                            BadgePill("\(wc.overloadedDays)d overloaded", tint: Palette.fail)
                                        } else if peakPct >= 99.5 {
                                            BadgePill("Bottleneck", tint: Palette.warning)
                                        } else if isHighLoad {
                                            BadgePill("High Load", tint: Palette.warning)
                                        }
                                    }
                                    ProgressView(value: min(wc.peakLoadFraction, 1.0))
                                        .tint(barTint)
                                }
                            }
                        }

                        if !report.exceptions.isEmpty {
                            Divider().opacity(0.6)
                            Text("Planner Exceptions (\(report.exceptions.count))")
                                .font(metrics.bodySemiboldFont)
                                .foregroundStyle(theme.primaryText)
                            let exRows = Array(report.exceptions.prefix(20))
                            VStack(spacing: 0) {
                                ForEach(Array(exRows.enumerated()), id: \.element.id) { idx, ex in
                                    ErpTableRow(index: idx, isLast: idx == exRows.count - 1) {
                                        BadgePill(
                                            ex.kind.uppercased(),
                                            tint: ex.kind == "shortage" || ex.kind == "past_due" ? Palette.fail : Palette.warning
                                        )
                                        PartIdLinkButton(partId: ex.partId) {
                                            model.openPart360(ex.partId)
                                        }
                                        Text(ex.message)
                                            .font(metrics.bodyFont)
                                            .foregroundStyle(theme.primaryText)
                                            .lineLimit(1)
                                        Spacer()
                                        Text(ex.date)
                                            .font(metrics.captionMonoFont)
                                            .numberRole()
                                            .foregroundStyle(theme.secondaryText)
                                    }
                                }
                            }
                        }

                        if !report.md04Lists.isEmpty {
                            Divider().opacity(0.6)
                            HStack(spacing: Spacing.s) {
                                Text("MD04 Stock / Requirements List")
                                    .font(metrics.bodySemiboldFont)
                                    .foregroundStyle(theme.primaryText)
                                Spacer()
                                Picker(
                                    "SKU",
                                    selection: Binding(
                                        get: { model.selectedMd04Part ?? report.md04Lists[0].id },
                                        set: { model.selectedMd04Part = $0 }
                                    )
                                ) {
                                    ForEach(report.md04Lists) { list in
                                        Text("\(list.partId) (\(list.plant) · LLC \(list.llc))").tag(list.id)
                                    }
                                }
                                .frame(maxWidth: 300)

                                if let md04 = model.activeMd04List {
                                    Button {
                                        model.openPart360(md04.partId)
                                    } label: {
                                        Label("Material 360°", systemImage: "cube.transparent")
                                    }
                                    .buttonStyle(ErpActionButtonStyle(tone: .accent, prominent: false))
                                }
                            }

                            if let md04 = model.activeMd04List {
                                VStack(spacing: 0) {
                                    ErpTableHeader {
                                        Text("Date").frame(width: 96, alignment: .leading)
                                        Text("Part").frame(width: 132, alignment: .leading)
                                        Text("Element").frame(width: 118, alignment: .leading)
                                        Text("Reference").frame(maxWidth: .infinity, alignment: .leading)
                                        Text("Change").frame(width: 82, alignment: .trailing)
                                        Text("Available").frame(width: 88, alignment: .trailing)
                                    }

                                    ForEach(Array(md04.rows.enumerated()), id: \.element.id) { idx, row in
                                        ErpTableRow(index: idx, isLast: idx == md04.rows.count - 1) {
                                            Text(row.date).font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 96, alignment: .leading)
                                            PartIdLinkButton(partId: md04.partId) {
                                                model.openPart360(md04.partId)
                                            }
                                            .frame(width: 132, alignment: .leading)
                                            Text(row.kindDisplayName).font(metrics.bodyFont).foregroundStyle(theme.primaryText).frame(width: 118, alignment: .leading)
                                            Text(row.referenceId).font(metrics.monoFont).foregroundStyle(theme.secondaryText).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                                            Text(row.changeQty)
                                                .font(metrics.monoSemiboldFont)
                                                .numberRole()
                                                .foregroundStyle(row.changeQty.hasPrefix("-") ? theme.fail : theme.pass)
                                                .frame(width: 82, alignment: .trailing)
                                            Text(row.availableQty)
                                                .font(metrics.monoSemiboldFont)
                                                .numberRole()
                                                .foregroundStyle(row.availableQty.hasPrefix("-") ? theme.fail : theme.primaryText)
                                                .frame(width: 88, alignment: .trailing)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

// MARK: - 3b. Live Universal Journal (ACDOCA) & OB52 12-Period Close Matrix

private struct UniversalJournalSectionView: View {
    let model: ErpWorkbenchModel
    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        switch model.journal {
        case .loading:
            ErpCard(title: "Universal Journal (ACDOCA) & OB52 Period Matrix", systemImage: "book.pages") {
                ProgressView("Querying live ACDOCA journal entries & OB52 fiscal periods…")
            }
        case .failed(let error):
            FailureState("Couldn't load ACDOCA Universal Journal", error: error) {
                Task { await model.loadJournal(refresh: true) }
            }
        case .loaded(let report):
            VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                journalKpiStrip(report)
                ob52CalendarCard(report.ob52, theme: theme)
                acdocaExplorerCard(report, theme: theme)
            }
        }
    }

    private func journalKpiStrip(_ report: ErpJournalReport) -> some View {
        let s = report.summary
        let allClosedFy = report.ob52.companies.allSatisfy { $0.fyClosedCount == 12 }
        let nextOpenCount = report.ob52.companies.filter { $0.nextFyP01Status == "open" }.count

        return LazyVGrid(
            columns: Array(repeating: GridItem(.flexible(), spacing: metrics.kpiGridGap), count: 4),
            spacing: metrics.kpiGridGap
        ) {
            KpiCard(
                title: "ACDOCA Entries",
                value: "\(s.matchedEntries) / \(s.totalEntriesInStore)",
                subtitle: "\(s.totalLines) debit/credit line legs",
                tint: Palette.marine
            )
            KpiCard(
                title: "Debit == Credit Proof",
                value: s.allBalanced ? "Balanced · 0.00" : "Diff \(s.difference ?? "Check")",
                subtitle: s.allBalanced ? "Zero unbalanced journals across all currencies" : "\(s.unbalancedEntries) unbalanced",
                tint: s.allBalanced ? Palette.pass : Palette.fail
            )
            KpiCard(
                title: s.totalsByCurrency.count > 1 ? "Volume by Currency" : "Total Functional Volume",
                value: s.totalsByCurrency.count > 1
                    ? "\(s.totalsByCurrency.count) Currencies"
                    : (s.totalsByCurrency.first.map { fmtGroupedMoney($0.value.debits, currency: $0.key) } ?? fmtGroupedMoney(s.totalFunctionalDebits ?? "0.00")),
                subtitle: s.totalsByCurrency.count > 1
                    ? s.totalsByCurrency.keys.sorted().compactMap { ccy in
                        s.totalsByCurrency[ccy].map { "\(ccy) \(fmtGroupedMoney($0.debits, currency: ccy))" }
                    }.joined(separator: " · ")
                    : "DR \(fmtGroupedMoney(s.totalFunctionalDebits ?? "0.00")) == CR \(fmtGroupedMoney(s.totalFunctionalCredits ?? "0.00"))",
                tint: .secondary
            )
            KpiCard(
                title: "OB52 Period Matrix",
                value: allClosedFy ? "FY\(report.ob52.fiscalYear) 12/12 Closed" : "FY\(report.ob52.fiscalYear) Active",
                subtitle: "\(nextOpenCount)/\(report.ob52.companies.count) entities open for \(report.ob52.nextFiscalYear)-01",
                tint: allClosedFy ? Palette.pass : Palette.marine
            )
        }
    }

    private func ob52CalendarCard(_ ob52: ErpJournalReport.Ob52Matrix, theme: ErpTheme) -> some View {
        let isDense = metrics.density == .dense
        return ErpCard(
            title: "OB52 12-Period Fiscal Calendar Grid (FY\(ob52.fiscalYear) + \(ob52.nextFiscalYear)-01 · Click any cell to filter ACDOCA)",
            systemImage: "calendar.badge.checkmark"
        ) {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                HStack(spacing: 10) {
                    BadgePill("Closed (Locked)", tint: .secondary)
                    BadgePill("Soft Closed", tint: Palette.warning)
                    BadgePill("Open (Posting Allowed)", tint: Palette.pass)
                    Spacer()
                    if !model.journalPeriodFilter.isEmpty {
                        Button {
                            model.journalPeriodFilter = ""
                            Task { await model.loadJournal(refresh: false) }
                        } label: {
                            Label("Clear Period \(model.journalPeriodFilter)", systemImage: "xmark.circle.fill")
                        }
                        .buttonStyle(ErpActionButtonStyle(tone: .accent, prominent: false))
                    }
                }

                ScrollView(.horizontal, showsIndicators: false) {
                    VStack(alignment: .leading, spacing: isDense ? 5 : 8) {
                        // Header row
                        HStack(spacing: isDense ? 4 : 6) {
                            Text("Entity")
                                .font(metrics.columnHeaderFont)
                                .foregroundStyle(theme.secondaryText)
                                .frame(width: 112, alignment: .leading)

                            if let sample = ob52.companies.first {
                                ForEach(sample.periods) { cell in
                                    Text(cell.label)
                                        .font(metrics.columnHeaderFont)
                                        .foregroundStyle(cell.fiscalYear == ob52.nextFiscalYear ? theme.pass : theme.secondaryText)
                                        .frame(width: isDense ? 58 : 68, alignment: .center)
                                }
                            }

                            Text("FY Summary")
                                .font(metrics.columnHeaderFont)
                                .foregroundStyle(theme.secondaryText)
                                .frame(width: 96, alignment: .trailing)
                        }
                        .padding(.bottom, 2)

                        Divider().opacity(0.6)

                        ForEach(ob52.companies) { row in
                            HStack(spacing: isDense ? 4 : 6) {
                                VStack(alignment: .leading, spacing: 1) {
                                    HStack(spacing: 4) {
                                        Text(row.company)
                                            .font(metrics.monoSemiboldFont)
                                            .foregroundStyle(theme.primaryText)
                                        Text(row.functionalCurrency)
                                            .font(metrics.captionFont)
                                            .foregroundStyle(theme.secondaryText)
                                    }
                                    Text(row.legalName)
                                        .font(.system(size: 9.5))
                                        .foregroundStyle(theme.secondaryText)
                                        .lineLimit(1)
                                }
                                .frame(width: 112, alignment: .leading)

                                ForEach(row.periods) { cell in
                                    let isSelected = model.journalCompanyFilter.uppercased() == row.company.uppercased()
                                        && model.journalPeriodFilter.uppercased() == cell.period.uppercased()
                                    ob52CellButton(company: row.company, cell: cell, isSelected: isSelected, theme: theme)
                                        .frame(width: isDense ? 58 : 68)
                                }

                                VStack(alignment: .trailing, spacing: 1) {
                                    Text("\(row.fyClosedCount)/12 Closed")
                                        .font(metrics.captionMonoFont)
                                        .foregroundStyle(row.fyClosedCount == 12 ? theme.pass : theme.secondaryText)
                                    Text("27-01 \(row.nextFyP01Status.uppercased())")
                                        .font(.system(size: 9.5, weight: .semibold, design: .monospaced))
                                        .foregroundStyle(row.nextFyP01Status == "open" ? theme.pass : theme.warning)
                                }
                                .frame(width: 96, alignment: .trailing)
                            }
                            .padding(.vertical, isDense ? 2 : 4)
                            if row.id != ob52.companies.last?.id {
                                Divider().opacity(0.45)
                            }
                        }
                    }
                }
            }
        }
    }

    private func ob52CellButton(
        company: String,
        cell: ErpJournalReport.Ob52Matrix.PeriodCell,
        isSelected: Bool,
        theme: ErpTheme
    ) -> some View {
        let isDense = metrics.density == .dense
        let tint: Color = switch cell.status {
        case "open": theme.pass
        case "soft_closed": theme.warning
        default: theme.secondaryText
        }
        let shortCode: String = switch cell.status {
        case "open": "OPEN"
        case "soft_closed": "SOFT"
        default: "CLSD"
        }
        let icon: String = switch cell.status {
        case "open": "lock.open.fill"
        case "soft_closed": "clock.fill"
        default: "lock.fill"
        }

        return Button {
            Task { await model.selectOb52Cell(company: company, period: cell.period) }
        } label: {
            VStack(spacing: isDense ? 1 : 2) {
                HStack(spacing: 3) {
                    Image(systemName: icon)
                        .font(.system(size: isDense ? 8 : 9, weight: .semibold))
                    Text(shortCode)
                        .font(.system(size: isDense ? 9 : 9.5, weight: .bold, design: .monospaced))
                }
                .foregroundStyle(cell.status == "open" ? theme.pass : tint)

                Text(cell.entryCount > 0 ? "\(cell.entryCount) JE" : "—")
                    .font(.system(size: isDense ? 8.5 : 9, design: .monospaced))
                    .foregroundStyle(cell.entryCount > 0 ? theme.primaryText : theme.secondaryText.opacity(0.7))
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, isDense ? 4 : 6)
            .padding(.horizontal, 3)
            .background(
                cell.status == "open"
                    ? theme.pass.opacity(theme.isDark ? 0.18 : 0.12)
                    : (cell.status == "soft_closed"
                        ? theme.warning.opacity(theme.isDark ? 0.18 : 0.12)
                        : theme.nestedSurface),
                in: .rect(cornerRadius: 6)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 6)
                    .strokeBorder(
                        isSelected ? theme.accent : (cell.status == "open" ? theme.pass.opacity(0.50) : theme.cardBorder),
                        lineWidth: isSelected ? 1.8 : 1
                    )
            )
        }
        .buttonStyle(.plain)
        .help("\(company) · \(cell.period) · \(cell.statusDisplayName) · \(cell.entryCount) entries\(cell.closedBy.map { " · Closed by \($0)" } ?? "")")
    }

    private func acdocaExplorerCard(_ report: ErpJournalReport, theme: ErpTheme) -> some View {
        @Bindable var model = model
        let companies = report.ob52.companies.map(\.company)
        let entries = model.filteredJournalEntries
        let sortedCurrencies = report.summary.totalsByCurrency.keys.sorted()

        return ErpCard(title: "ACDOCA Universal Journal Explorer", systemImage: "list.bullet.rectangle.portrait") {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                // Filter bar + exact Debit==Credit balance badges
                HStack(spacing: Spacing.s) {
                    FlowWrapLayout(spacing: 6, lineSpacing: 6) {
                        FilterChipButton(
                            title: "All Entities",
                            tint: Palette.marine,
                            isSelected: model.journalCompanyFilter.uppercased() == "ALL"
                        ) {
                            model.journalCompanyFilter = "ALL"
                            Task { await model.loadJournal(refresh: false) }
                        }

                        ForEach(companies, id: \.self) { co in
                            FilterChipButton(
                                title: co,
                                tint: Palette.marine,
                                isSelected: model.journalCompanyFilter.uppercased() == co.uppercased()
                            ) {
                                model.journalCompanyFilter = co
                                Task { await model.loadJournal(refresh: false) }
                            }
                        }
                    }

                    Spacer(minLength: Spacing.s)

                    HStack(spacing: 6) {
                        Image(systemName: "magnifyingglass")
                            .foregroundStyle(theme.secondaryText)
                            .font(.system(size: 11.5))
                        TextField("Search doc, GL acct, part, ref, memo…", text: $model.journalSearchQuery)
                            .textFieldStyle(.plain)
                            .font(metrics.bodyFont)
                            .frame(width: 240)
                            .onSubmit {
                                Task { await model.loadJournal(refresh: false) }
                            }
                        if !model.journalSearchQuery.isEmpty {
                            Button {
                                model.journalSearchQuery = ""
                                Task { await model.loadJournal(refresh: false) }
                            } label: {
                                Image(systemName: "xmark.circle.fill")
                                    .foregroundStyle(theme.secondaryText)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(.horizontal, 9)
                    .padding(.vertical, metrics.density == .dense ? 4 : 6)
                    .background(theme.nestedSurface, in: .rect(cornerRadius: 7))
                    .overlay(
                        RoundedRectangle(cornerRadius: 7)
                            .strokeBorder(theme.cardBorder, lineWidth: 1)
                    )

                    Button("Query") {
                        Task { await model.loadJournal(refresh: false) }
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .accent, prominent: false))
                }

                // Per-currency exact 0.00 Debit == Credit verification ribbon
                if !sortedCurrencies.isEmpty {
                    HStack(spacing: 8) {
                        ForEach(sortedCurrencies, id: \.self) { ccy in
                            if let tot = report.summary.totalsByCurrency[ccy] {
                                BadgePill(
                                    "\(ccy): DR \(fmtGroupedMoney(tot.debits)) == CR \(fmtGroupedMoney(tot.credits)) · Δ \(tot.difference)",
                                    tint: tot.balanced ? Palette.pass : Palette.fail
                                )
                            }
                        }
                        Spacer()
                        Text("\(entries.count) journal\(entries.count == 1 ? "" : "s") shown")
                            .font(metrics.captionMonoFont)
                            .foregroundStyle(theme.secondaryText)
                    }
                }

                if entries.isEmpty {
                    Text("No ACDOCA journal entries match the active filters.")
                        .font(metrics.bodyFont)
                        .foregroundStyle(theme.secondaryText)
                        .padding(.vertical, Spacing.s)
                } else {
                    VStack(spacing: 0) {
                        ErpTableHeader {
                            Text("").frame(width: 22)
                            Text("Document ID").frame(width: 148, alignment: .leading)
                            Text("Entity / Period").frame(width: 122, alignment: .leading)
                            Text("Posting Date").frame(width: 92, alignment: .leading)
                            Text("Reference").frame(maxWidth: .infinity, alignment: .leading)
                            Text("Posted By").frame(width: 118, alignment: .leading)
                            Text("Debit / Credit").frame(width: 142, alignment: .trailing)
                            Text("Balance").frame(width: 78, alignment: .trailing)
                        }

                        ForEach(Array(entries.enumerated()), id: \.element.id) { idx, entry in
                            let isExpanded = model.expandedJournalEntryIds.contains(entry.id)
                            VStack(spacing: 0) {
                                Button {
                                    withAnimation(.easeInOut(duration: 0.14)) {
                                        model.toggleJournalEntry(entry.id)
                                    }
                                } label: {
                                    ErpTableRow(index: idx, isLast: idx == entries.count - 1 && !isExpanded, showDivider: !isExpanded) {
                                        Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                                            .font(.system(size: 10, weight: .semibold))
                                            .foregroundStyle(theme.secondaryText)
                                            .frame(width: 22, alignment: .center)

                                        HStack(spacing: 5) {
                                            Text(entry.id)
                                                .font(metrics.monoSemiboldFont)
                                                .foregroundStyle(theme.primaryText)
                                                .lineLimit(1)
                                            if entry.isReversal {
                                                BadgePill("REV", tint: Palette.warning)
                                            }
                                        }
                                        .frame(width: 148, alignment: .leading)

                                        HStack(spacing: 4) {
                                            BadgePill(entry.company, tint: Palette.marine)
                                            Text(entry.period)
                                                .font(metrics.captionMonoFont)
                                                .foregroundStyle(theme.secondaryText)
                                        }
                                        .frame(width: 122, alignment: .leading)

                                        Text(entry.postingDate)
                                            .font(metrics.monoFont)
                                            .numberRole()
                                            .foregroundStyle(theme.secondaryText)
                                            .frame(width: 92, alignment: .leading)

                                        Text(entry.reference)
                                            .font(metrics.bodyFont)
                                            .foregroundStyle(theme.primaryText)
                                            .lineLimit(1)
                                            .frame(maxWidth: .infinity, alignment: .leading)

                                        Text(entry.postedBy)
                                            .font(metrics.captionFont)
                                            .foregroundStyle(theme.secondaryText)
                                            .lineLimit(1)
                                            .frame(width: 118, alignment: .leading)

                                        Text(entry.totalFunctionalDebit.map { fmtGroupedMoney($0, currency: entry.functionalCurrency) } ?? "MIXED")
                                            .font(metrics.monoSemiboldFont)
                                            .numberRole()
                                            .foregroundStyle(theme.primaryText)
                                            .lineLimit(1)
                                            .frame(width: 142, alignment: .trailing)

                                        HStack(spacing: 3) {
                                            Image(systemName: entry.isBalanced ? "checkmark.circle.fill" : "xmark.circle.fill")
                                                .foregroundStyle(entry.isBalanced ? theme.pass : theme.fail)
                                            Text(entry.isBalanced ? "0.00" : "ERR")
                                                .font(metrics.captionMonoFont)
                                                .foregroundStyle(entry.isBalanced ? theme.pass : theme.fail)
                                        }
                                        .frame(width: 78, alignment: .trailing)
                                    }
                                }
                                .buttonStyle(.plain)

                                if isExpanded {
                                    journalEntryLinesDrawer(entry, theme: theme)
                                    if idx != entries.count - 1 {
                                        Rectangle()
                                            .fill(theme.dividerColor(density: metrics.density))
                                            .frame(height: 1)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func journalEntryLinesDrawer(_ entry: ErpJournalReport.Entry, theme: ErpTheme) -> some View {
        VStack(alignment: .leading, spacing: metrics.density == .dense ? 4 : 6) {
            HStack(spacing: Spacing.m) {
                Text("Event #\(entry.eventSeq) · \(entry.eventType) · \(entry.lineCount) line legs")
                    .font(metrics.captionMonoFont)
                    .foregroundStyle(theme.secondaryText)
                if let rev = entry.reversesEntryId {
                    BadgePill("Reverses \(rev)", tint: Palette.warning)
                }
                Spacer()
                Text("Doc Date \(entry.documentDate) · Tx \(entry.currency) / Func \(entry.functionalCurrency)")
                    .font(metrics.captionMonoFont)
                    .foregroundStyle(theme.secondaryText)
            }

            VStack(spacing: 0) {
                HStack {
                    Text("#").frame(width: 28, alignment: .leading)
                    Text("Account").frame(width: 210, alignment: .leading)
                    Text("Side").frame(width: 52, alignment: .center)
                    Text("Debit").frame(width: 112, alignment: .trailing)
                    Text("Credit").frame(width: 112, alignment: .trailing)
                    Text("Dimensions / Part / Memo").frame(maxWidth: .infinity, alignment: .leading)
                }
                .font(metrics.columnHeaderFont)
                .foregroundStyle(theme.secondaryText)
                .padding(.vertical, 4)

                Divider().opacity(0.6)

                ForEach(entry.lines) { line in
                    let isDebit = line.side.lowercased() == "debit"
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        Text("\(line.lineNo)")
                            .font(metrics.captionMonoFont)
                            .foregroundStyle(theme.secondaryText)
                            .frame(width: 28, alignment: .leading)

                        VStack(alignment: .leading, spacing: 1) {
                            HStack(spacing: 5) {
                                Text(line.account)
                                    .font(metrics.monoSemiboldFont)
                                    .foregroundStyle(theme.primaryText)
                                Text(line.accountName)
                                    .font(metrics.captionFont)
                                    .foregroundStyle(theme.secondaryText)
                                    .lineLimit(1)
                            }
                        }
                        .frame(width: 210, alignment: .leading)

                        BadgePill(isDebit ? "DR" : "CR", tint: isDebit ? Palette.marine : Palette.pass)
                            .frame(width: 52, alignment: .center)

                        Text(line.functionalDebit == "0.00" ? "—" : fmtGroupedMoney(line.functionalDebit, currency: line.functionalCurrency))
                            .font(metrics.monoFont)
                            .numberRole()
                            .foregroundStyle(isDebit ? theme.primaryText : theme.secondaryText)
                            .frame(width: 112, alignment: .trailing)

                        Text(line.functionalCredit == "0.00" ? "—" : fmtGroupedMoney(line.functionalCredit, currency: line.functionalCurrency))
                            .font(metrics.monoFont)
                            .numberRole()
                            .foregroundStyle(!isDebit ? theme.primaryText : theme.secondaryText)
                            .frame(width: 112, alignment: .trailing)

                        HStack(spacing: 6) {
                            if let partId = line.partId, !partId.isEmpty {
                                PartIdLinkButton(partId: partId) {
                                    model.openPart360(partId)
                                }
                            }
                            if let wbs = line.wbs, !wbs.isEmpty {
                                BadgePill(wbs, tint: Palette.marine)
                            }
                            if let cc = line.costCenter, !cc.isEmpty {
                                BadgePill("CC \(cc)", tint: .secondary)
                            }
                            if let partner = line.partnerCompany, !partner.isEmpty {
                                BadgePill("IC \(partner)", tint: Palette.warning)
                            }
                            if !line.memo.isEmpty {
                                Text(line.memo)
                                    .font(metrics.captionFont)
                                    .foregroundStyle(theme.secondaryText)
                                    .lineLimit(1)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .padding(.vertical, metrics.density == .dense ? 3 : 5)

                    if line.id != entry.lines.last?.id {
                        Divider().opacity(0.4)
                    }
                }
            }
        }
        .padding(metrics.density == .dense ? 9 : 12)
        .background(theme.nestedSurface)
        .overlay(
            Rectangle()
                .fill(theme.accent)
                .frame(width: 3),
            alignment: .leading
        )
    }
}

// MARK: - 4. SAP Shadow Audit & Statutory Compliance

private struct AuditComplianceSectionView: View {
    let model: ErpWorkbenchModel
    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        switch model.audit {
        case .loading:
            Waiting("Running SAP shadow-diff audit & xmllint schema validation…")
        case .failed(let error):
            FailureState("Couldn't run ERP audit", error: error) {
                Task { await model.loadAudit() }
            }
        case .loaded(let report):
            VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                auditKpiStrip(report)
                HStack(alignment: .top, spacing: metrics.sectionSpacing) {
                    sapCard(report.sap, theme: theme)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                    complianceCard(report.compliance, theme: theme)
                        .frame(width: 530, alignment: .top)
                        .frame(maxHeight: .infinity, alignment: .top)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .padding(metrics.pagePadding)
        }
    }

    private func auditKpiStrip(_ report: ErpAuditReport) -> some View {
        let sap = report.sap
        let comp = report.compliance
        let countries = Set(comp.artifacts.map { String($0.jurisdiction.prefix(2)).uppercased() }).sorted().joined(separator: " · ")
        return LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: metrics.kpiGridGap), count: 4), spacing: metrics.kpiGridGap) {
            KpiCard(
                title: "SAP discrepancies",
                value: "\(sap.summary.totalAnomalies)",
                subtitle: "\(sap.summary.criticalCount) critical · \(sap.summary.errorCount) error · \(sap.summary.warningCount) warning",
                tint: sap.summary.criticalCount > 0 ? Palette.fail : Palette.warning
            )
            KpiCard(
                title: "Cross-ERP Rescue STO Plans",
                value: "\(sap.summary.rescuePlanCount)",
                subtitle: sap.summary.rescuePlanCount > 0 ? "Rescues \(sap.summary.totalRescuedQty) units across S/4 → B1" : "No regional stockouts",
                tint: Palette.marine
            )
            KpiCard(
                title: "7-Country Statutory Compliance",
                value: "\(comp.passedCount)/\(comp.totalCount) Valid",
                subtitle: comp.failedCount == 0 ? "\(countries.isEmpty ? "US·DE·MX·FR·IT·BR·IN" : countries) verified" : "\(comp.failedCount) failed validation",
                tint: comp.failedCount == 0 ? Palette.pass : Palette.fail
            )
            KpiCard(
                title: "Audit Engine Mode",
                value: sap.source == "live_csv" ? "Live S/4 + B1 CSVs" : sap.source.capitalized,
                subtitle: "xmllint XSD + jsonschema + OpenSSL",
                tint: Palette.marine
            )
        }
    }

    private func prioritizedAnomalies(for sap: ErpAuditReport.SapAudit) -> [ErpAuditReport.SapAudit.Anomaly] {
        model.filteredSapAnomalies.sorted { lhs, rhs in
            let rank: (ErpAuditReport.SapAudit.Anomaly) -> Int = { a in
                if a.hasRescuePlan || a.rescuePlan != nil { return 0 }
                switch a.severity.lowercased() {
                case "critical": return 1
                case "error": return 2
                default: return 3
                }
            }
            return rank(lhs) < rank(rhs)
        }
    }

    private func fiscalIdentifierLabel(for jurisdiction: String) -> String {
        switch String(jurisdiction.prefix(2)).uppercased() {
        case "BR": "Chave de Acesso"
        case "IN": "NIC IRN"
        case "MX": "SAT UUID"
        default: "Fiscal ID"
        }
    }

    private func prioritizedArtifacts(from artifacts: [ErpAuditReport.ComplianceAudit.Artifact]) -> [ErpAuditReport.ComplianceAudit.Artifact] {
        let order: (ErpAuditReport.ComplianceAudit.Artifact) -> (Int, Int, String) = { art in
            let hasPathRank = art.path != nil ? 0 : 1
            let name = art.filename.lowercased()
            let jur = String(art.jurisdiction.prefix(2)).uppercased()
            let kindRank: Int
            if jur == "FR" && name.contains("facturx") { kindRank = 0 }
            else if jur == "IT" { kindRank = 1 }
            else if jur == "BR" { kindRank = 2 }
            else if jur == "IN" { kindRank = 3 }
            else if jur == "MX" && name.contains("pagos") { kindRank = 4 }
            else if jur == "MX" && art.fiscalUuid != nil && name.contains("domestic") { kindRank = 5 }
            else if jur == "DE" && name.contains("xrechnung") { kindRank = 6 }
            else if jur == "US" && name.contains("return") { kindRank = 7 }
            else if jur == "FR" && name.contains("fec") { kindRank = 8 }
            else if jur == "MX" && name.contains("cancel") { kindRank = 9 }
            else if jur == "DE" && name.contains("peppol") { kindRank = 10 }
            else if jur == "DE" && name.contains("gobd") { kindRank = 11 }
            else { kindRank = 12 }
            return (hasPathRank, kindRank, art.filename)
        }
        return artifacts.sorted { order($0) < order($1) }
    }

    private func sapCard(_ sap: ErpAuditReport.SapAudit, theme: ErpTheme) -> some View {
        @Bindable var model = model
        let rescuePlans: [ErpAuditReport.SapAudit.RescuePlan] = sap.rescuePlans.isEmpty
            ? sap.anomalies.compactMap(\.rescuePlan)
            : sap.rescuePlans
        let items = prioritizedAnomalies(for: sap)

        return ErpCard(title: "SAP S/4HANA + Business One (B1) Shadow-Diff Audit", systemImage: "exclamationmark.shield") {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                HStack(spacing: Spacing.s) {
                    Text("\(items.count) of \(sap.summary.totalAnomalies) findings")
                        .font(metrics.bodyFont)
                        .foregroundStyle(theme.secondaryText)
                    Spacer()
                    Picker("Severity", selection: $model.auditSeverityFilter) {
                        Text("All").tag("all")
                        Text("Critical").tag("critical")
                        Text("Error").tag("error")
                        Text("Warning").tag("warning")
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .frame(width: 240)
                }

                if !rescuePlans.isEmpty {
                    ForEach(rescuePlans) { plan in
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(spacing: Spacing.s) {
                                Image(systemName: "arrow.triangle.branch")
                                    .foregroundStyle(theme.accent)
                                Text("Automated Cross-ERP Rescue STO Plan · \(plan.b1DocNum)")
                                    .font(metrics.bodySemiboldFont)
                                    .foregroundStyle(theme.accent)
                                Spacer()
                                BadgePill("Rescued \(plan.rescuedQty)/\(plan.shortfallQty) \(plan.unit)", tint: Palette.pass)
                            }
                            HStack(spacing: 4) {
                                Text("Customer \(plan.customerCode) at \(plan.b1Entity)/\(plan.b1Plant) short \(plan.shortfallQty) \(plan.unit) of")
                                    .font(metrics.captionFont)
                                    .foregroundStyle(theme.secondaryText)
                                PartIdLinkButton(partId: plan.canonicalPartId) {
                                    model.openPart360(plan.canonicalPartId)
                                }
                            }
                            ForEach(plan.legs) { leg in
                                Text("↳ Transfer \(leg.transferQty) \(leg.unit) \(leg.canonicalPartId): \(leg.fromCompany)/\(leg.fromPlant) (\(leg.fromStorageLocation)) → \(leg.toCompany)/\(leg.toPlant) (\(leg.toWarehouse)) · \(leg.estimatedLeadDays)d lead")
                                    .font(metrics.captionMonoFont)
                                    .foregroundStyle(theme.primaryText)
                            }
                        }
                        .padding(metrics.density == .dense ? 8 : 11)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(theme.accent.opacity(theme.isDark ? 0.14 : 0.08), in: .rect(cornerRadius: 8))
                        .overlay(
                            RoundedRectangle(cornerRadius: 8)
                                .strokeBorder(theme.accent.opacity(theme.isDark ? 0.38 : 0.28), lineWidth: 1)
                        )
                    }
                }

                if items.isEmpty {
                    Text(sap.source == "none"
                        ? "No SAP S/4 or B1 CSV extracts found in this workspace."
                        : "No anomalies match the selected severity filter.")
                        .font(metrics.bodyFont)
                        .foregroundStyle(theme.secondaryText)
                } else {
                    Divider().opacity(0.6)
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(Array(items.enumerated()), id: \.element.id) { idx, anomaly in
                                VStack(alignment: .leading, spacing: metrics.density == .dense ? 3 : 5) {
                                    HStack(spacing: 6) {
                                        BadgePill(
                                            anomaly.severity.uppercased(),
                                            tint: anomaly.severity == "critical" ? Palette.fail : (anomaly.severity == "error" ? Palette.warning : .secondary)
                                        )
                                        BadgePill(anomaly.categoryLabel, tint: Palette.marine)
                                        Text(anomaly.code)
                                            .font(metrics.captionMonoFont)
                                            .foregroundStyle(theme.secondaryText)
                                            .lineLimit(1)
                                        Spacer()
                                        Text(anomaly.entities.joined(separator: " · "))
                                            .font(metrics.captionFont)
                                            .foregroundStyle(theme.secondaryText)
                                    }
                                    Text(anomaly.description)
                                        .font(metrics.bodyFont)
                                        .foregroundStyle(theme.primaryText)
                                        .fixedSize(horizontal: false, vertical: true)
                                    Text("Remediation: \(anomaly.remediation)")
                                        .font(metrics.captionFont)
                                        .foregroundStyle(theme.secondaryText)
                                        .fixedSize(horizontal: false, vertical: true)
                                }
                                .padding(.horizontal, metrics.rowHorizontalPadding)
                                .padding(.vertical, metrics.rowVerticalPadding)
                                .background(idx % 2 == 1 ? theme.zebraFill(metrics: metrics) : Color.clear)
                                if idx != items.count - 1 {
                                    Rectangle()
                                        .fill(theme.dividerColor(density: metrics.density))
                                        .frame(height: 1)
                                }
                            }
                        }
                        .padding(.trailing, Spacing.xs)
                    }
                }
            }
            .frame(maxHeight: .infinity, alignment: .top)
        }
    }

    private func complianceCard(_ comp: ErpAuditReport.ComplianceAudit, theme: ErpTheme) -> some View {
        let supportedOrder = comp.jurisdictionsSupported ?? ["US", "DE", "MX", "FR", "IT", "BR", "IN"]
        let groupedMap: [String: (Int, Int)] = Dictionary(grouping: comp.artifacts) {
            String($0.jurisdiction.prefix(2)).uppercased()
        }.mapValues { list in (list.filter(\.valid).count, list.count) }
        let groupedCounts: [(String, Int, Int)] = supportedOrder.compactMap { code in
            if let pair = groupedMap[code] {
                return (code, pair.0, pair.1)
            }
            return nil
        } + groupedMap
            .filter { !supportedOrder.contains($0.key) }
            .map { ($0.key, $0.value.0, $0.value.1) }
            .sorted { $0.0 < $1.0 }
        let activeFilter = model.complianceCountryFilter.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        let isFiltered = !activeFilter.isEmpty && activeFilter != "ALL"
        let ordered = prioritizedArtifacts(from: model.filteredComplianceArtifacts)

        return ErpCard(title: "7-Country Statutory Compliance (US · DE · MX · FR · IT · BR · IN)", systemImage: "doc.badge.checkmark") {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                FlowWrapLayout(spacing: 6, lineSpacing: 6) {
                    FilterChipButton(
                        title: "All \(comp.passedCount)/\(comp.totalCount)",
                        tint: Palette.marine,
                        isSelected: !isFiltered
                    ) {
                        model.selectComplianceCountry("ALL")
                    }
                    .help("Show statutory compliance artifacts for all jurisdictions")

                    ForEach(groupedCounts, id: \.0) { jur, passed, total in
                        FilterChipButton(
                            title: "\(jur) \(passed)/\(total)",
                            tint: passed == total ? Palette.pass : Palette.fail,
                            isSelected: activeFilter == jur
                        ) {
                            model.selectComplianceCountry(jur)
                        }
                        .help("Filter compliance artifacts by \(jur) (\(passed) of \(total) valid)")
                    }
                }

                if isFiltered {
                    HStack(spacing: Spacing.s) {
                        Text("Showing \(ordered.count) of \(comp.totalCount) artifacts for \(activeFilter)")
                            .font(metrics.captionFont)
                            .foregroundStyle(theme.secondaryText)
                        Spacer()
                        Button("Show All") {
                            model.selectComplianceCountry("ALL")
                        }
                        .buttonStyle(.plain)
                        .font(metrics.captionMediumFont)
                        .foregroundStyle(theme.accent)
                    }
                }

                if ordered.isEmpty {
                    Text(
                        comp.artifacts.isEmpty
                            ? "No statutory compliance artifacts found under `compliance/` in this workspace."
                            : "No statutory compliance artifacts match jurisdiction \(activeFilter)."
                    )
                    .font(metrics.bodyFont)
                    .foregroundStyle(theme.secondaryText)
                } else {
                    Divider().opacity(0.6)
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(Array(ordered.enumerated()), id: \.element.id) { idx, art in
                                HStack(alignment: .top, spacing: Spacing.s) {
                                    Image(systemName: art.valid ? "checkmark.seal.fill" : "xmark.seal.fill")
                                        .font(.system(size: metrics.density == .dense ? 12 : 14))
                                        .foregroundStyle(art.valid ? theme.pass : theme.fail)
                                        .padding(.top, 2)

                                    VStack(alignment: .leading, spacing: metrics.density == .dense ? 2 : 3) {
                                        HStack(spacing: 6) {
                                            BadgePill(art.jurisdiction, tint: Palette.marine)
                                            Text(formatComplianceDisplayTitle(art.format))
                                                .font(metrics.bodySemiboldFont)
                                                .foregroundStyle(theme.primaryText)
                                                .lineLimit(1)
                                            Text("(\(art.company))")
                                                .font(metrics.captionFont)
                                                .foregroundStyle(theme.secondaryText)
                                        }
                                        HStack(spacing: 6) {
                                            Text(art.invoiceId)
                                                .font(metrics.captionMonoFont)
                                                .foregroundStyle(theme.secondaryText)
                                                .lineLimit(1)
                                            Text("· \(art.filename)")
                                                .font(metrics.captionFont)
                                                .foregroundStyle(theme.secondaryText)
                                                .lineLimit(1)
                                        }
                                        Text(art.validator)
                                            .font(metrics.captionMonoFont)
                                            .foregroundStyle(theme.secondaryText)
                                            .lineLimit(1)
                                        if let uuid = art.fiscalUuid {
                                            Text("\(fiscalIdentifierLabel(for: art.jurisdiction)): \(uuid)")
                                                .font(metrics.captionMonoFont)
                                                .foregroundStyle(theme.accent)
                                                .textSelection(.enabled)
                                                .lineLimit(1)
                                        }
                                        ForEach(art.errors, id: \.self) { err in
                                            Text(err)
                                                .font(metrics.captionFont)
                                                .foregroundStyle(theme.fail)
                                        }
                                    }

                                    Spacer(minLength: 4)

                                    if let path = art.path {
                                        Button("Reveal") {
                                            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
                                        }
                                        .buttonStyle(ErpActionButtonStyle(tone: .neutral, prominent: false))
                                    }
                                }
                                .padding(.horizontal, metrics.rowHorizontalPadding)
                                .padding(.vertical, metrics.rowVerticalPadding)
                                .background(idx % 2 == 1 ? theme.zebraFill(metrics: metrics) : Color.clear)
                                if idx != ordered.count - 1 {
                                    Rectangle()
                                        .fill(theme.dividerColor(density: metrics.density))
                                        .frame(height: 1)
                                }
                            }
                        }
                        .padding(.trailing, Spacing.xs)
                    }
                }
            }
            .frame(maxHeight: .infinity, alignment: .top)
        }
    }
}

// MARK: - 5. Agentic Copilots, Live Interactive Human Approval Queue & Printable PDFs

private struct CopilotsDocsSectionView: View {
    let model: ErpWorkbenchModel
    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        switch model.copilots {
        case .loading:
            Waiting("Loading ApprovalQueue & Printable PDF / PDF/A-3b catalog…")
        case .failed(let error):
            FailureState("Couldn't load Copilots & Printable Docs", error: error) {
                Task { await model.loadCopilots(refresh: true) }
            }
        case .loaded(let report):
            VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                copilotsKpiStrip(report)
                HStack(alignment: .top, spacing: metrics.sectionSpacing) {
                    approvalQueueCard(report, theme: theme)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                    printableDocsCard(report, theme: theme)
                        .frame(width: 520, alignment: .top)
                        .frame(maxHeight: .infinity, alignment: .top)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .padding(metrics.pagePadding)
        }
    }

    private func copilotsKpiStrip(_ report: ErpCopilotsReport) -> some View {
        let s = report.summary
        return LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: metrics.kpiGridGap), count: 4), spacing: metrics.kpiGridGap) {
            KpiCard(
                title: "Human Approval Queue",
                value: "\(s.pendingApproval) Pending",
                subtitle: "\(s.total) total proposals · \(report.sourceDisplayName)",
                tint: s.pendingApproval > 0 ? Palette.warning : Palette.pass
            )
            KpiCard(
                title: "RBAC Guardrail",
                value: model.selectedRbacRole.isAgent ? "Agent (Blocked)" : "Role: \(model.selectedRbacRole.displayName)",
                subtitle: report.rbac.humanApprovalRequired ? "Role::Agent cannot approve or execute" : "Open policy",
                tint: model.selectedRbacRole.isAgent ? Palette.fail : Palette.marine
            )
            KpiCard(
                title: "Queue Lifecycle",
                value: "\(s.approved) Appr · \(s.executed) Exec",
                subtitle: "\(s.rejected) rejected · SQLite WAL event-sourced",
                tint: s.executed > 0 || s.approved > 0 ? Palette.pass : .secondary
            )
            KpiCard(
                title: "Printable PDF / PDF/A-3b",
                value: "\(report.documents.count) Templates",
                subtitle: "Pure-Rust PDF 1.7 + Hybrid Factur-X + QR",
                tint: Palette.marine
            )
        }
    }

    private func approvalQueueCard(_ report: ErpCopilotsReport, theme: ErpTheme) -> some View {
        @Bindable var model = model
        let items = model.filteredCopilotProposals

        return ErpCard(title: "Agentic Copilots & Human Approval Queue", systemImage: "person.badge.shield.checkmark") {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                // Header row with RBAC Role Picker + Dry-Run button
                HStack(spacing: Spacing.s) {
                    HStack(spacing: 6) {
                        Label("Acting RBAC Role:", systemImage: model.selectedRbacRole.isAgent ? "lock.shield.fill" : "person.badge.key.fill")
                            .font(metrics.captionMediumFont)
                            .foregroundStyle(model.selectedRbacRole.isAgent ? theme.fail : theme.accent)

                        Picker("RBAC Role", selection: $model.selectedRbacRole) {
                            ForEach(ErpRbacRole.allCases) { role in
                                Text(role.displayName).tag(role)
                            }
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .frame(width: 122)

                        if model.selectedRbacRole.isAgent {
                            BadgePill("Propose-Only · Fail-Closed", tint: Palette.fail)
                        }
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(
                        (model.selectedRbacRole.isAgent ? theme.fail : theme.accent).opacity(theme.isDark ? 0.14 : 0.08),
                        in: .rect(cornerRadius: 7)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 7)
                            .strokeBorder((model.selectedRbacRole.isAgent ? theme.fail : theme.accent).opacity(0.32), lineWidth: 1)
                    )

                    BadgePill(
                        report.sourceDisplayName,
                        tint: report.source == "event_store" ? Palette.pass : Palette.warning
                    )

                    Spacer()

                    Button {
                        Task { await model.loadCopilots(refresh: true, dryRunPreview: true) }
                    } label: {
                        Label("Dry-Run Preview", systemImage: "play.circle")
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .neutral, prominent: false))
                }

                // Live RBAC guardrail or SQLite commit feedback banner
                if let fb = model.copilotDecisionFeedback {
                    let bannerTint = fb.isError ? theme.fail : theme.pass
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: fb.isForbidden ? "hand.raised.slash.fill" : (fb.isError ? "exclamationmark.triangle.fill" : "checkmark.seal.fill"))
                            .foregroundStyle(bannerTint)
                            .font(.system(size: 14, weight: .semibold))
                            .padding(.top, 1)

                        VStack(alignment: .leading, spacing: 2) {
                            Text(fb.title)
                                .font(metrics.bodySemiboldFont)
                                .foregroundStyle(bannerTint)
                            Text(fb.message)
                                .font(metrics.captionFont)
                                .foregroundStyle(theme.primaryText)
                                .fixedSize(horizontal: false, vertical: true)
                        }

                        Spacer()

                        if fb.isForbidden && model.selectedRbacRole.isAgent {
                            Button("Switch to Buyer") {
                                model.selectedRbacRole = .buyer
                            }
                            .buttonStyle(ErpActionButtonStyle(tone: .accent, prominent: true))
                        }

                        Button {
                            model.copilotDecisionFeedback = nil
                        } label: {
                            Image(systemName: "xmark")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(theme.secondaryText)
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(metrics.density == .dense ? 8 : 11)
                    .background(bannerTint.opacity(theme.isDark ? 0.16 : 0.10), in: .rect(cornerRadius: 8))
                    .overlay(
                        RoundedRectangle(cornerRadius: 8)
                            .strokeBorder(bannerTint.opacity(theme.isDark ? 0.45 : 0.35), lineWidth: 1)
                    )
                }

                // Filter bar
                HStack(spacing: Spacing.s) {
                    Text("\(items.count) of \(report.summary.total) proposals")
                        .font(metrics.bodyFont)
                        .foregroundStyle(theme.secondaryText)
                    Spacer()
                    Picker("Status", selection: $model.copilotStatusFilter) {
                        Text("All").tag("all")
                        Text("Pending").tag("pending_approval")
                        Text("Approved").tag("approved")
                        Text("Executed").tag("executed")
                        Text("Rejected").tag("rejected")
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .frame(width: 320)
                }

                if items.isEmpty {
                    Text("No copilot proposals match this filter. Click Dry-Run Preview or run copilots via bomcad serve to inspect live proposals.")
                        .font(metrics.bodyFont)
                        .foregroundStyle(theme.secondaryText)
                        .padding(.top, Spacing.xs)
                } else {
                    Divider().opacity(0.6)
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(Array(items.enumerated()), id: \.element.id) { idx, prop in
                                proposalRow(prop, rbac: report.rbac, index: idx, isLast: idx == items.count - 1, theme: theme)
                            }
                        }
                        .padding(.trailing, Spacing.xs)
                    }
                }
            }
            .frame(maxHeight: .infinity, alignment: .top)
        }
    }

    private func proposalRow(
        _ prop: ErpCopilotsReport.Proposal,
        rbac: ErpCopilotsReport.RbacPolicy,
        index: Int,
        isLast: Bool,
        theme: ErpTheme
    ) -> some View {
        let isExpanded = model.expandedProposalIds.contains(prop.id)
        let isDeciding = model.decidingProposalId == prop.id
        let isPending = prop.status == "pending_approval"
        let isApproved = prop.status == "approved"
        let isExecuted = prop.status == "executed"
        let isRejected = prop.status == "rejected"

        return VStack(alignment: .leading, spacing: metrics.density == .dense ? 4 : 7) {
            HStack(spacing: 6) {
                BadgePill(prop.severity.uppercased(), tint: severityTint(prop.severity))
                BadgePill(prop.statusDisplayName, tint: statusTint(prop.status))
                BadgePill(prop.copilotDisplayName, tint: Palette.marine)
                Spacer()
                Text([prop.company, prop.plant].compactMap { $0 }.joined(separator: " / "))
                    .font(metrics.captionMonoFont)
                    .foregroundStyle(theme.secondaryText)
            }

            Text(prop.title)
                .font(metrics.bodySemiboldFont)
                .foregroundStyle(theme.primaryText)
                .fixedSize(horizontal: false, vertical: true)

            Text(prop.summary)
                .font(metrics.captionFont)
                .foregroundStyle(theme.secondaryText)
                .fixedSize(horizontal: false, vertical: true)

            HStack(spacing: Spacing.s) {
                Label("Action: \(prop.actionDisplayName)", systemImage: "bolt.shield")
                    .font(metrics.captionMediumFont)
                    .foregroundStyle(theme.secondaryText)
                Text("·")
                    .foregroundStyle(theme.secondaryText.opacity(0.6))
                Label(
                    "Required: \(prop.requiredHumanRoles.map(\.capitalized).joined(separator: " / "))",
                    systemImage: "person.fill.checkmark"
                )
                .font(metrics.captionMediumFont)
                .foregroundStyle(theme.accent)
                Spacer()
                Text(prop.id)
                    .font(metrics.captionMonoFont)
                    .foregroundStyle(theme.secondaryText)
                    .lineLimit(1)
            }

            if let decider = prop.decidedBy {
                Text("Decided by \(decider)\(prop.decisionNote.map { " — \($0)" } ?? "")")
                    .font(metrics.captionFont)
                    .foregroundStyle(isRejected ? theme.fail : theme.pass)
            }
            if let execBy = prop.executedBy {
                Text("Executed idempotently by \(execBy)\(prop.executedAt.map { " · \($0)" } ?? "")")
                    .font(metrics.captionFont)
                    .foregroundStyle(theme.pass)
            }
            if let execResult = prop.executionResult, execResult != .null {
                HStack(spacing: 6) {
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(theme.pass)
                        .font(.caption)
                    Text("Result: \(formatCompactJson(execResult))")
                        .font(metrics.captionMonoFont)
                        .foregroundStyle(theme.pass)
                        .lineLimit(2)
                        .textSelection(.enabled)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(theme.pass.opacity(theme.isDark ? 0.14 : 0.08), in: .rect(cornerRadius: 6))
            }

            // Interactive Native Approve · Reject · Execute Action Bar (`erp.copilot_decide`)
            HStack(spacing: Spacing.s) {
                Button {
                    withAnimation(.easeInOut(duration: 0.15)) {
                        model.toggleProposalEvidence(prop.id)
                    }
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                            .font(.system(size: 9.5, weight: .semibold))
                        Text(isExpanded ? "Hide Evidence" : "Evidence")
                    }
                }
                .buttonStyle(ErpActionButtonStyle(tone: .neutral, prominent: false))

                Spacer(minLength: Spacing.s)

                if isDeciding {
                    ProgressView()
                        .controlSize(.small)
                } else if isPending {
                    Button {
                        Task { await model.decideCopilotProposal(id: prop.id, decision: "approve") }
                    } label: {
                        Label("Approve", systemImage: "checkmark.circle.fill")
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .pass, prominent: true))
                    .help("Approve as \(model.selectedRbacRole.displayName) via live erp.copilot_decide")

                    Button {
                        Task {
                            await model.decideCopilotProposal(
                                id: prop.id,
                                decision: "reject",
                                reason: "Rejected by \(model.selectedRbacRole.displayName) in Bomcad.app"
                            )
                        }
                    } label: {
                        Label("Reject", systemImage: "xmark.circle")
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .fail, prominent: false))
                    .help("Reject as \(model.selectedRbacRole.displayName) via live erp.copilot_decide")

                    Button {
                        Task { await model.decideCopilotProposal(id: prop.id, decision: "execute") }
                    } label: {
                        Label("Execute", systemImage: "bolt.fill")
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .accent, prominent: false))
                    .help("Execute proposal (requires prior human approval)")
                } else if isApproved {
                    Button {
                        Task { await model.decideCopilotProposal(id: prop.id, decision: "execute") }
                    } label: {
                        Label("Execute Now", systemImage: "bolt.fill")
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .accent, prominent: true))
                    .help("Commit approved proposal idempotently to SQLite WAL EventStore as \(model.selectedRbacRole.displayName)")

                    Button {
                        Task {
                            await model.decideCopilotProposal(
                                id: prop.id,
                                decision: "reject",
                                reason: "Cancelled prior to execution by \(model.selectedRbacRole.displayName)"
                            )
                        }
                    } label: {
                        Label("Reject", systemImage: "xmark.circle")
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .fail, prominent: false))
                } else if isExecuted {
                    BadgePill("Committed to EventStore", tint: Palette.pass)
                } else if isRejected {
                    BadgePill("Rejected", tint: Palette.fail)
                }
            }
            .padding(.top, 2)

            if isExpanded {
                proposalEvidencePanel(prop, rbac: rbac, theme: theme)
            }
        }
        .padding(.horizontal, metrics.rowHorizontalPadding)
        .padding(.vertical, metrics.rowVerticalPadding)
        .background(index % 2 == 1 ? theme.zebraFill(metrics: metrics) : Color.clear)
        .overlay(alignment: .bottom) {
            if !isLast {
                Rectangle()
                    .fill(theme.dividerColor(density: metrics.density))
                    .frame(height: 1)
            }
        }
    }

    private func printableDocsCard(_ report: ErpCopilotsReport, theme: ErpTheme) -> some View {
        ErpCard(title: "Printable PDF / Hybrid PDF/A-3b / QR Traveler", systemImage: "doc.richtext") {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                if let exported = model.lastExportedPdf {
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: Spacing.s) {
                            Image(systemName: "checkmark.seal.fill")
                                .foregroundStyle(theme.pass)
                            Text(exported.title ?? exported.kind)
                                .font(metrics.bodySemiboldFont)
                                .foregroundStyle(theme.primaryText)
                                .lineLimit(1)
                            Spacer()
                            BadgePill("\(ByteCountFormatter.string(fromByteCount: Int64(exported.bytes), countStyle: .file))", tint: Palette.pass)
                        }
                        HStack(spacing: Spacing.s) {
                            if let xml = exported.embeddedXmlName {
                                BadgePill("PDF/A-3b · \(xml)", tint: Palette.marine)
                            }
                            Text(URL(fileURLWithPath: exported.path).lastPathComponent)
                                .font(metrics.captionMonoFont)
                                .foregroundStyle(theme.secondaryText)
                                .lineLimit(1)
                            Spacer()
                            Button("Preview") {
                                NSWorkspace.shared.open(URL(fileURLWithPath: exported.path))
                            }
                            .buttonStyle(ErpActionButtonStyle(tone: .accent, prominent: true))
                            Button("Reveal") {
                                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: exported.path)])
                            }
                            .buttonStyle(ErpActionButtonStyle(tone: .neutral, prominent: false))
                        }
                    }
                    .padding(metrics.density == .dense ? 8 : 10)
                    .background(theme.pass.opacity(theme.isDark ? 0.14 : 0.09), in: .rect(cornerRadius: 8))
                    .overlay(
                        RoundedRectangle(cornerRadius: 8)
                            .strokeBorder(theme.pass.opacity(0.35), lineWidth: 1)
                    )
                }

                if let exportErr = model.pdfExportError {
                    Label(exportErr, systemImage: "exclamationmark.triangle.fill")
                        .font(metrics.captionFont)
                        .foregroundStyle(theme.fail)
                }

                Divider().opacity(0.6)

                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(Array(report.documents.enumerated()), id: \.element.id) { idx, doc in
                            let isExporting = model.exportingPdfKind == doc.kind
                            let display = formatPrintableDocumentDisplay(doc)
                            VStack(alignment: .leading, spacing: metrics.density == .dense ? 3 : 5) {
                                HStack(spacing: 6) {
                                    Image(systemName: doc.isHybridPdfA3 ? "doc.badge.gearshape.fill" : (doc.kind == "traveler" ? "qrcode" : "doc.fill"))
                                        .foregroundStyle(doc.isHybridPdfA3 ? theme.pass : theme.accent)
                                    Text(display.title)
                                        .font(metrics.bodySemiboldFont)
                                        .foregroundStyle(theme.primaryText)
                                        .lineLimit(1)
                                    Spacer(minLength: Spacing.s)
                                    BadgePill(
                                        doc.isHybridPdfA3 ? "PDF/A-3b" : "PDF 1.7",
                                        tint: doc.isHybridPdfA3 ? Palette.pass : Palette.marine
                                    )
                                    .layoutPriority(1)
                                }
                                Text(doc.subtitle)
                                    .font(metrics.captionFont)
                                    .foregroundStyle(theme.secondaryText)
                                    .fixedSize(horizontal: false, vertical: true)

                                HStack(spacing: Spacing.s) {
                                    Text(display.referenceLine)
                                        .font(metrics.captionMonoFont)
                                        .foregroundStyle(theme.secondaryText)
                                        .textSelection(.enabled)
                                        .lineLimit(1)
                                    if let xml = doc.embeddedXmlName {
                                        BadgePill("XML: \(xml)", tint: Palette.pass)
                                    }
                                    Spacer(minLength: Spacing.xs)
                                    if isExporting {
                                        ProgressView()
                                            .controlSize(.small)
                                    } else {
                                        Button {
                                            Task {
                                                await model.exportPdf(kind: doc.kind, openInPreview: true, revealInFinder: false)
                                            }
                                        } label: {
                                            Label(doc.isHybridPdfA3 ? "Export PDF/A-3b" : (doc.kind == "traveler" ? "QR Traveler" : "Generate & Open"), systemImage: "doc.viewfinder")
                                        }
                                        .buttonStyle(ErpActionButtonStyle(tone: doc.isHybridPdfA3 ? .pass : .accent, prominent: true))
                                        .layoutPriority(1)

                                        Button {
                                            Task {
                                                await model.exportPdf(kind: doc.kind, openInPreview: false, revealInFinder: true)
                                            }
                                        } label: {
                                            Label("Reveal", systemImage: "folder")
                                        }
                                        .buttonStyle(ErpActionButtonStyle(tone: .neutral, prominent: false))
                                        .layoutPriority(1)
                                    }
                                }
                            }
                            .padding(.horizontal, metrics.rowHorizontalPadding)
                            .padding(.vertical, metrics.rowVerticalPadding)
                            .background(idx % 2 == 1 ? theme.zebraFill(metrics: metrics) : Color.clear)
                            if idx != report.documents.count - 1 {
                                Rectangle()
                                    .fill(theme.dividerColor(density: metrics.density))
                                    .frame(height: 1)
                            }
                        }
                    }
                    .padding(.trailing, Spacing.xs)
                }
            }
            .frame(maxHeight: .infinity, alignment: .top)
        }
    }

    private func proposalEvidencePanel(
        _ prop: ErpCopilotsReport.Proposal,
        rbac: ErpCopilotsReport.RbacPolicy,
        theme: ErpTheme
    ) -> some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            HStack(spacing: Spacing.s) {
                Label("Proposal Evidence & Audit Trail", systemImage: "shield.lefthalf.filled")
                    .font(metrics.captionMediumFont)
                    .foregroundStyle(theme.accent)
                Spacer()
                if rbac.humanApprovalRequired && !rbac.agentCanApprove {
                    BadgePill("Human Approval Required", tint: Palette.marine)
                }
            }

            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: Spacing.m, verticalSpacing: 4) {
                GridRow {
                    Text("Action Kind").font(metrics.columnHeaderFont).foregroundStyle(theme.secondaryText)
                    HStack(spacing: 6) {
                        Text(prop.actionDisplayName).font(metrics.captionMediumFont).foregroundStyle(theme.primaryText)
                        Text(prop.actionKind).font(metrics.captionMonoFont).foregroundStyle(theme.secondaryText).textSelection(.enabled)
                    }
                }
                GridRow {
                    Text("Proposed By").font(metrics.columnHeaderFont).foregroundStyle(theme.secondaryText)
                    Text(prop.proposedByActor).font(metrics.captionMonoFont).foregroundStyle(theme.primaryText).textSelection(.enabled)
                }
                GridRow {
                    Text("Proposed At").font(metrics.columnHeaderFont).foregroundStyle(theme.secondaryText)
                    Text(prop.proposedAt).font(metrics.captionMonoFont).foregroundStyle(theme.primaryText).textSelection(.enabled)
                }
                GridRow {
                    Text("Required Roles").font(metrics.columnHeaderFont).foregroundStyle(theme.secondaryText)
                    FlowWrapLayout(spacing: 4, lineSpacing: 4) {
                        ForEach(prop.requiredHumanRoles, id: \.self) { role in
                            BadgePill(role.capitalized, tint: Palette.marine)
                        }
                    }
                }
                if let ev = prop.evidence, ev != .null {
                    GridRow {
                        Text("Evidence").font(metrics.columnHeaderFont).foregroundStyle(theme.secondaryText)
                        Text(formatCompactJson(ev))
                            .font(metrics.captionMonoFont)
                            .foregroundStyle(theme.primaryText)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                }
                if let payload = prop.actionPayload, payload != .null {
                    GridRow {
                        Text("Action Payload").font(metrics.columnHeaderFont).foregroundStyle(theme.secondaryText)
                        Text(formatCompactJson(payload))
                            .font(metrics.captionMonoFont)
                            .foregroundStyle(theme.secondaryText)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                }
            }
        }
        .padding(metrics.density == .dense ? 8 : 11)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.nestedSurface, in: .rect(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .strokeBorder(theme.accent.opacity(0.28), lineWidth: 1)
        )
    }

    private func severityTint(_ severity: String) -> Color {
        switch severity.lowercased() {
        case "critical": Palette.fail
        case "high", "warning": Palette.warning
        default: .secondary
        }
    }

    private func statusTint(_ status: String) -> Color {
        switch status.lowercased() {
        case "pending_approval": Palette.warning
        case "approved": Palette.marine
        case "executed": Palette.pass
        case "rejected": Palette.fail
        default: .secondary
        }
    }
}

// MARK: - 6. Interactive Material Master 360° Sheet (`MM03 · CS03 · CS15 · MD04`)

private enum Part360Tab: String, CaseIterable, Identifiable {
    case masterStock
    case bomWhereUsed
    case ordersMd04
    case anomalies

    var id: String { rawValue }

    var title: String {
        switch self {
        case .masterStock: "MM03 & MATDOC Stock"
        case .bomWhereUsed: "BOM (CS03) & Where-Used (CS15)"
        case .ordersMd04: "Open Orders & MD04"
        case .anomalies: "SAP Anomalies"
        }
    }
}

private struct Part360InspectorSheet: View {
    let tab: TabModel
    let model: ErpWorkbenchModel
    @State private var activeTab: Part360Tab = .masterStock
    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)

        VStack(spacing: 0) {
            // Sheet Header
            HStack(spacing: Spacing.m) {
                if !model.part360History.isEmpty {
                    Button {
                        model.navigateBackPart360()
                    } label: {
                        Label("Back", systemImage: "chevron.left")
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .neutral, prominent: false))
                }

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 8) {
                        Text(model.part360.value?.partId ?? model.inspectedPartId ?? "Material 360°")
                            .font(.system(size: 16, weight: .bold, design: .monospaced))
                            .foregroundStyle(theme.primaryText)
                            .textSelection(.enabled)
                        if let mm = model.part360.value?.materialMaster {
                            BadgePill(mm.materialType, tint: Palette.marine)
                            BadgePill(mm.makeOrBuy.uppercased(), tint: mm.makeOrBuy == "make" ? Palette.pass : Palette.warning)
                            if let valMethod = mm.valuationMethod {
                                BadgePill(valMethod.replacingOccurrences(of: "_", with: " ").uppercased(), tint: .secondary)
                            }
                        }
                    }
                    Text(model.part360.value?.materialMaster.description ?? "Material Master 360° · MM03 · CS03 · CS15 · MATDOC · MD04")
                        .font(metrics.bodyFont)
                        .foregroundStyle(theme.secondaryText)
                        .lineLimit(1)
                }

                Spacer()

                if let part = model.part360.value,
                   let stageSpec = ErpWorkbenchModel.stageViewSpec(for: part)
                {
                    Button {
                        model.closePart360()
                        tab.show(stageSpec)
                    } label: {
                        Label(
                            part.isUsingParentMesh ? "Open 3D Model (\(part.parentMeshPartId ?? "Assembly"))" : "Open 3D Model",
                            systemImage: "cube.fill"
                        )
                    }
                    .buttonStyle(ErpActionButtonStyle(tone: .accent, prominent: true))
                    .help(part.effectiveMeshPath ?? "Open local .mesh on the native Mac 3D stage")
                }

                Button {
                    model.closePart360()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 12, weight: .semibold))
                        .frame(width: 24, height: 24)
                }
                .buttonStyle(ErpActionButtonStyle(tone: .neutral, prominent: false))
                .keyboardShortcut(.cancelAction)
            }
            .padding(metrics.pagePadding)
            .background(theme.toolbarBackground)

            Divider()

            switch model.part360 {
            case .loading:
                Waiting("Loading live Material Master 360° (MM03 · CS03 · CS15 · MATDOC · MD04)…")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(theme.canvasBackground)

            case .failed(let error):
                FailureState("Couldn't load Material 360° for \(model.inspectedPartId ?? "part")", error: error) {
                    if let pid = model.inspectedPartId {
                        Task { await model.loadPart360(pid) }
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(theme.canvasBackground)

            case .loaded(let part):
                VStack(spacing: 0) {
                    // Inner tab bar
                    HStack(spacing: 8) {
                        ForEach(Part360Tab.allCases) { item in
                            let selected = activeTab == item
                            let suffix: String = switch item {
                            case .bomWhereUsed: " (\(part.bom.componentCount)/\(part.whereUsed.count))"
                            case .ordersMd04: " (\(part.documentsSummary.openPoCount + part.documentsSummary.openWoCount + part.documentsSummary.openSoCount))"
                            case .anomalies: " (\(part.sapAnomaliesCount))"
                            case .masterStock: ""
                            }
                            Button {
                                activeTab = item
                            } label: {
                                Text("\(item.title)\(suffix)")
                                    .font(.system(size: 12, weight: selected ? .semibold : .medium))
                                    .foregroundStyle(selected ? theme.accent : theme.secondaryText)
                                    .padding(.horizontal, 11)
                                    .padding(.vertical, 6)
                                    .background(
                                        selected ? theme.accent.opacity(theme.isDark ? 0.18 : 0.11) : Color.clear,
                                        in: .rect(cornerRadius: 7)
                                    )
                            }
                            .buttonStyle(.plain)
                        }
                        Spacer()
                    }
                    .padding(.horizontal, metrics.pagePadding)
                    .padding(.vertical, 8)
                    .background(theme.toolbarBackground.opacity(0.6))

                    Divider()

                    ScrollView {
                        VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                            summaryStrip(part)

                            switch activeTab {
                            case .masterStock:
                                masterAndStockContent(part, theme: theme)
                            case .bomWhereUsed:
                                bomAndWhereUsedContent(part, theme: theme)
                            case .ordersMd04:
                                ordersAndMd04Content(part, theme: theme)
                            case .anomalies:
                                anomaliesContent(part, theme: theme)
                            }
                        }
                        .padding(metrics.pagePadding)
                    }
                    .background(theme.canvasBackground)
                }
            }
        }
        .frame(minWidth: 920, idealWidth: 1020, minHeight: 680, idealHeight: 760)
    }

    private func summaryStrip(_ part: ErpPart360) -> some View {
        let valSummary = part.stock.valuationByCurrency
            .sorted { $0.key < $1.key }
            .map { "\(fmtGroupedMoney($0.value, currency: $0.key))" }
            .joined(separator: " · ")

        return LazyVGrid(
            columns: Array(repeating: GridItem(.flexible(), spacing: metrics.kpiGridGap), count: 5),
            spacing: metrics.kpiGridGap
        ) {
            KpiCard(
                title: "MATDOC On-Hand",
                value: "\(formatDecimalString(part.stock.totalOnHand)) \(part.materialMaster.baseUnit)",
                subtitle: "Avail \(formatDecimalString(part.stock.totalAvailable)) · \(part.stock.fifoLayerCount) FIFO layers",
                tint: Palette.marine
            )
            KpiCard(
                title: "Inventory Valuation",
                value: valSummary.isEmpty ? "0.00 \(part.materialMaster.currency)" : valSummary,
                subtitle: part.materialMaster.unitCost.map { "Std/Unit \(fmtGroupedMoney($0, currency: part.materialMaster.currency))" } ?? "No cost master",
                tint: Palette.pass
            )
            KpiCard(
                title: "BOM · Where-Used",
                value: "\(part.bom.componentCount) Comp · \(part.whereUsed.count) Parents",
                subtitle: part.bom.rolledUpMaterialCost.map { "Rolled mat \(fmtGroupedMoney($0, currency: part.materialMaster.currency))" } ?? "Rolled mat Unavailable",
                tint: Palette.marine
            )
            KpiCard(
                title: "Open PO / WO / SO",
                value: "\(part.documentsSummary.openPoCount) / \(part.documentsSummary.openWoCount) / \(part.documentsSummary.openSoCount)",
                subtitle: "MD04 End Avail \(formatDecimalString(part.md04.projectedEndingAvailable))",
                tint: part.md04.exceptionsCount > 0 ? Palette.warning : Palette.pass
            )
            KpiCard(
                title: "SAP Anomalies",
                value: part.sapAnomaliesCount == 0 ? "0 Clean" : "\(part.sapAnomaliesCount) Findings",
                subtitle: part.effectiveMeshPath != nil ? "3D .mesh Ready" : "No local .mesh",
                tint: part.sapAnomaliesCount > 0 ? Palette.fail : Palette.pass
            )
        }
    }

    @ViewBuilder
    private func masterAndStockContent(_ part: ErpPart360, theme: ErpTheme) -> some View {
        // MM03 Plant profiles & approved vendors
        ErpCard(title: "MM03 Material Master & Plant Profiles", systemImage: "tag") {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                HStack(spacing: 20) {
                    MetricReadout(label: "Material Type", value: part.materialMaster.materialType)
                    MetricReadout(label: "Base UoM", value: part.materialMaster.baseUnit)
                    MetricReadout(label: "Lead Time", value: part.materialMaster.leadDays.map { "\($0) days" } ?? "—")
                    MetricReadout(label: "Safety Stock", value: part.materialMaster.safetyStock ?? "0")
                    MetricReadout(label: "Lot Sizing", value: part.materialMaster.lotSizing ?? "lot_for_lot")
                    if let weight = part.materialMaster.grossWeight {
                        MetricReadout(label: "Gross Weight", value: "\(weight) \(part.materialMaster.weightUnit ?? "kg")")
                    }
                }

                if !part.materialMaster.plants.isEmpty {
                    Divider().opacity(0.6)
                    VStack(spacing: 0) {
                        ErpTableHeader {
                            Text("Plant").frame(width: 90, alignment: .leading)
                            Text("Company").frame(width: 72, alignment: .leading)
                            Text("MRP / Proc").frame(width: 108, alignment: .leading)
                            Text("Lead").frame(width: 64, alignment: .trailing)
                            Text("Safety Stk").frame(width: 82, alignment: .trailing)
                            Text("Lot Sizing").frame(maxWidth: .infinity, alignment: .leading)
                            Text("Unit Cost").frame(width: 100, alignment: .trailing)
                        }
                        ForEach(Array(part.materialMaster.plants.enumerated()), id: \.element.id) { idx, pl in
                            ErpTableRow(index: idx, isLast: idx == part.materialMaster.plants.count - 1) {
                                Text(pl.plant).font(metrics.monoSemiboldFont).foregroundStyle(theme.primaryText).frame(width: 90, alignment: .leading)
                                Text(pl.company ?? "—").font(metrics.monoFont).foregroundStyle(theme.secondaryText).frame(width: 72, alignment: .leading)
                                Text("\(pl.mrpType) / \(pl.procurementType)").font(metrics.monoFont).foregroundStyle(theme.primaryText).frame(width: 108, alignment: .leading)
                                Text("\(pl.leadDays)d").font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 64, alignment: .trailing)
                                Text(pl.safetyStock).font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 82, alignment: .trailing)
                                Text(pl.lotSizing).font(metrics.captionMonoFont).foregroundStyle(theme.secondaryText).frame(maxWidth: .infinity, alignment: .leading)
                                Text(pl.unitCost.map { fmtGroupedMoney($0) } ?? "—").font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 100, alignment: .trailing)
                            }
                        }
                    }
                }

                if !part.materialMaster.approvedVendors.isEmpty {
                    Divider().opacity(0.6)
                    Text("Approved Vendors (\(part.materialMaster.approvedVendors.count))")
                        .font(metrics.bodySemiboldFont)
                        .foregroundStyle(theme.primaryText)
                    ForEach(part.materialMaster.approvedVendors) { v in
                        HStack(spacing: Spacing.s) {
                            Text(v.vendorName).font(metrics.bodyMediumFont).foregroundStyle(theme.primaryText)
                            if let vid = v.vendorId { BadgePill(vid, tint: Palette.marine) }
                            if let vpn = v.vendorPartNumber, !vpn.isEmpty {
                                Text("MPN \(vpn)").font(metrics.captionMonoFont).foregroundStyle(theme.secondaryText)
                            }
                            Spacer()
                            if let price = v.unitPrice {
                                Text(fmtGroupedMoney(price, currency: v.currency))
                                    .font(metrics.monoSemiboldFont).foregroundStyle(theme.primaryText)
                            }
                            if let lead = v.leadDays {
                                BadgePill("\(lead)d lead", tint: .secondary)
                            }
                        }
                    }
                }
            }
        }

        // MATDOC Positions & FIFO Layers
        ErpCard(title: "MATDOC Stock Positions & FIFO Valuation Layers (\(part.stock.fifoLayerCount) layers)", systemImage: "shippingbox") {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                if part.stock.positions.isEmpty {
                    Text("No live MATDOC stock positions for \(part.partId).")
                        .font(metrics.bodyFont)
                        .foregroundStyle(theme.secondaryText)
                } else {
                    VStack(spacing: 0) {
                        ErpTableHeader {
                            Text("Company / Plant").frame(width: 150, alignment: .leading)
                            Text("Bucket").frame(width: 140, alignment: .leading)
                            Text("GL Acct").frame(width: 72, alignment: .leading)
                            Text("On-Hand").frame(width: 82, alignment: .trailing)
                            Text("Avail").frame(width: 78, alignment: .trailing)
                            Text("Layers").frame(width: 60, alignment: .trailing)
                            Text("Total Value").frame(maxWidth: .infinity, alignment: .trailing)
                        }
                        ForEach(Array(part.stock.positions.enumerated()), id: \.element.id) { idx, pos in
                            let bInfo = formatStockBucket(pos.bucket)
                            ErpTableRow(index: idx, isLast: idx == part.stock.positions.count - 1) {
                                Text("\(pos.company) · \(pos.plant)/\(pos.storageLocation)")
                                    .font(metrics.monoFont).foregroundStyle(theme.primaryText)
                                    .frame(width: 150, alignment: .leading)
                                BadgePill(bInfo.label, tint: bInfo.tint).frame(width: 140, alignment: .leading)
                                Text(pos.glAccount).font(metrics.monoFont).foregroundStyle(theme.secondaryText).frame(width: 72, alignment: .leading)
                                Text("\(formatDecimalString(pos.onHand)) \(pos.unit)").font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 82, alignment: .trailing)
                                Text(formatDecimalString(pos.available)).font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 78, alignment: .trailing)
                                Text("\(pos.fifoLayersCount)").font(metrics.monoFont).numberRole().foregroundStyle(theme.secondaryText).frame(width: 60, alignment: .trailing)
                                Text(fmtGroupedMoney(pos.totalValue, currency: pos.currency)).font(metrics.monoSemiboldFont).numberRole().foregroundStyle(theme.primaryText).frame(maxWidth: .infinity, alignment: .trailing)
                            }
                        }
                    }
                }

                if !part.stock.fifoLayers.isEmpty {
                    Divider().opacity(0.6)
                    Text("FIFO Cost Layers (Oldest-First)")
                        .font(metrics.bodySemiboldFont)
                        .foregroundStyle(theme.primaryText)
                    VStack(spacing: 0) {
                        ErpTableHeader {
                            Text("Layer ID").frame(width: 140, alignment: .leading)
                            Text("Entity / Loc").frame(width: 130, alignment: .leading)
                            Text("Received").frame(width: 100, alignment: .leading)
                            Text("Rem. Qty").frame(width: 80, alignment: .trailing)
                            Text("Unit Cost").frame(width: 100, alignment: .trailing)
                            Text("Rem. Value").frame(maxWidth: .infinity, alignment: .trailing)
                        }
                        ForEach(Array(part.stock.fifoLayers.prefix(15).enumerated()), id: \.element.id) { idx, layer in
                            ErpTableRow(index: idx, isLast: idx == min(part.stock.fifoLayers.count, 15) - 1) {
                                Text(layer.layerId).font(metrics.captionMonoFont).foregroundStyle(theme.primaryText).lineLimit(1).frame(width: 140, alignment: .leading)
                                Text("\(layer.company)/\(layer.plant)/\(layer.storageLocation)").font(metrics.captionMonoFont).foregroundStyle(theme.secondaryText).frame(width: 130, alignment: .leading)
                                Text(String(layer.receivedAt.prefix(10))).font(metrics.monoFont).foregroundStyle(theme.secondaryText).frame(width: 100, alignment: .leading)
                                Text(layer.remainingQty).font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 80, alignment: .trailing)
                                Text(fmtGroupedMoney(layer.unitCost, currency: layer.currency)).font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 100, alignment: .trailing)
                                Text(fmtGroupedMoney(layer.remainingValue, currency: layer.currency)).font(metrics.monoSemiboldFont).numberRole().foregroundStyle(theme.primaryText).frame(maxWidth: .infinity, alignment: .trailing)
                            }
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func bomAndWhereUsedContent(_ part: ErpPart360, theme: ErpTheme) -> some View {
        ErpCard(title: "CS03 Single-Level BOM Components (\(part.bom.componentCount) · Click to Drill Down)", systemImage: "list.bullet.indent") {
            if part.bom.components.isEmpty {
                Text("\(part.partId) is a leaf component with no child BOM lines.")
                    .font(metrics.bodyFont)
                    .foregroundStyle(theme.secondaryText)
            } else {
                VStack(spacing: 0) {
                    ErpTableHeader {
                        Text("Component Part").frame(width: 168, alignment: .leading)
                        Text("Description").frame(maxWidth: .infinity, alignment: .leading)
                        Text("Qty Per").frame(width: 76, alignment: .trailing)
                        Text("On-Hand").frame(width: 78, alignment: .trailing)
                        Text("Ext. Cost").frame(width: 108, alignment: .trailing)
                        Text("Source").frame(width: 86, alignment: .trailing)
                    }
                    ForEach(Array(part.bom.components.enumerated()), id: \.element.id) { idx, comp in
                        ErpTableRow(index: idx, isLast: idx == part.bom.components.count - 1) {
                            PartIdLinkButton(partId: comp.childPartId) {
                                model.openPart360(comp.childPartId)
                            }
                            .frame(width: 168, alignment: .leading)
                            Text(comp.description).font(metrics.bodyFont).foregroundStyle(theme.primaryText).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                            Text("\(comp.qtyPer) \(comp.unit)").font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 76, alignment: .trailing)
                            Text(comp.onHandQty).font(metrics.monoFont).numberRole().foregroundStyle(comp.onHandQty == "0" ? theme.warning : theme.pass).frame(width: 78, alignment: .trailing)
                            Text(comp.extendedCost.map { fmtGroupedMoney($0, currency: part.materialMaster.currency) } ?? "—").font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 108, alignment: .trailing)
                            Text(comp.source).font(metrics.captionMonoFont).foregroundStyle(theme.secondaryText).frame(width: 86, alignment: .trailing)
                        }
                    }
                }
            }
        }

        ErpCard(title: "CS15 Multi-Level Where-Used Parents (\(part.whereUsed.count) · Click to Drill Up)", systemImage: "arrow.up.left.and.arrow.down.right") {
            if part.whereUsed.isEmpty {
                Text("\(part.partId) is a top-level assembly (not consumed by any parent BOM).")
                    .font(metrics.bodyFont)
                    .foregroundStyle(theme.secondaryText)
            } else {
                VStack(spacing: 0) {
                    ErpTableHeader {
                        Text("Level").frame(width: 56, alignment: .leading)
                        Text("Parent Assembly").frame(width: 176, alignment: .leading)
                        Text("Description").frame(maxWidth: .infinity, alignment: .leading)
                        Text("Via Child").frame(width: 136, alignment: .leading)
                        Text("Qty Per").frame(width: 80, alignment: .trailing)
                    }
                    ForEach(Array(part.whereUsed.enumerated()), id: \.element.id) { idx, wu in
                        ErpTableRow(index: idx, isLast: idx == part.whereUsed.count - 1) {
                            BadgePill("L\(wu.level)", tint: Palette.marine).frame(width: 56, alignment: .leading)
                            PartIdLinkButton(partId: wu.parentPartId) {
                                model.openPart360(wu.parentPartId)
                            }
                            .frame(width: 176, alignment: .leading)
                            Text(wu.parentDescription).font(metrics.bodyFont).foregroundStyle(theme.primaryText).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                            Text(wu.viaChildPartId).font(metrics.captionMonoFont).foregroundStyle(theme.secondaryText).lineLimit(1).frame(width: 136, alignment: .leading)
                            Text("\(wu.qtyPer) \(wu.unit)").font(metrics.monoFont).numberRole().foregroundStyle(theme.primaryText).frame(width: 80, alignment: .trailing)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func ordersAndMd04Content(_ part: ErpPart360, theme: ErpTheme) -> some View {
        ErpCard(title: "Open Purchase, Work & Sales Orders", systemImage: "doc.text.magnifyingglass") {
            VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                HStack(spacing: 22) {
                    MetricReadout(label: "Open POs", value: "\(part.documentsSummary.openPoCount) (Qty \(part.documentsSummary.openPoQty))")
                    MetricReadout(label: "Open WOs", value: "\(part.documentsSummary.openWoCount) (Qty \(part.documentsSummary.openWoQty))")
                    MetricReadout(label: "Open SOs", value: "\(part.documentsSummary.openSoCount) (Qty \(part.documentsSummary.openSoQty))")
                }

                if !part.openPurchaseOrders.isEmpty {
                    Divider().opacity(0.6)
                    Text("Open Purchase Orders").font(metrics.bodySemiboldFont).foregroundStyle(theme.primaryText)
                    ForEach(part.openPurchaseOrders) { po in
                        HStack(spacing: Spacing.s) {
                            Text(po.poId).font(metrics.monoSemiboldFont).foregroundStyle(theme.primaryText)
                            BadgePill(po.status.uppercased(), tint: Palette.marine)
                            Text(po.vendorName ?? po.plant).font(metrics.captionFont).foregroundStyle(theme.secondaryText)
                            Spacer()
                            Text("Open \(po.openQty)/\(po.orderedQty) \(po.unit)").font(metrics.monoFont).foregroundStyle(theme.primaryText)
                            if let eta = po.expectedDelivery {
                                Text("ETA \(eta)").font(metrics.captionMonoFont).foregroundStyle(theme.secondaryText)
                            }
                        }
                    }
                }

                if !part.openWorkOrders.isEmpty {
                    Divider().opacity(0.6)
                    Text("Open Work Orders").font(metrics.bodySemiboldFont).foregroundStyle(theme.primaryText)
                    ForEach(part.openWorkOrders) { wo in
                        HStack(spacing: Spacing.s) {
                            Text(wo.woId).font(metrics.monoSemiboldFont).foregroundStyle(theme.primaryText)
                            BadgePill(wo.role == "produced_assembly" ? "Make" : "Component", tint: Palette.pass)
                            Text(wo.plant).font(metrics.captionFont).foregroundStyle(theme.secondaryText)
                            Spacer()
                            Text("Open \(wo.openQty)/\(wo.plannedQty) \(wo.unit)").font(metrics.monoFont).foregroundStyle(theme.primaryText)
                            Text("Due \(wo.plannedDue)").font(metrics.captionMonoFont).foregroundStyle(theme.secondaryText)
                        }
                    }
                }

                if !part.openSalesOrders.isEmpty {
                    Divider().opacity(0.6)
                    Text("Open Sales Orders & ETO Demands").font(metrics.bodySemiboldFont).foregroundStyle(theme.primaryText)
                    ForEach(part.openSalesOrders) { so in
                        HStack(spacing: Spacing.s) {
                            Text(so.soId).font(metrics.monoSemiboldFont).foregroundStyle(theme.primaryText)
                            BadgePill(so.status.uppercased(), tint: Palette.warning)
                            if let cust = so.customerId {
                                Text(cust).font(metrics.captionFont).foregroundStyle(theme.secondaryText)
                            }
                            Spacer()
                            Text("Open \(so.openQty)/\(so.orderedQty) \(so.unit)").font(metrics.monoFont).foregroundStyle(theme.primaryText)
                            if let req = so.requestedDeliveryDate {
                                Text("Req \(req)").font(metrics.captionMonoFont).foregroundStyle(theme.secondaryText)
                            }
                        }
                    }
                }
            }
        }

        ErpCard(title: "Live MD04 Stock / Requirements & APS CTP", systemImage: "calendar.badge.clock") {
            if !part.md04.hasMrpData {
                Text("No MRP demand/supply rows for \(part.partId).")
                    .font(metrics.bodyFont)
                    .foregroundStyle(theme.secondaryText)
            } else {
                VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
                    HStack(spacing: 20) {
                        MetricReadout(label: "Starting Stock", value: part.md04.startingStock)
                        MetricReadout(label: "Total Supply", value: part.md04.totalSupplyQty, tint: Palette.pass)
                        MetricReadout(label: "Total Demand", value: part.md04.totalDemandQty, tint: Palette.warning)
                        MetricReadout(label: "Ending Avail", value: part.md04.projectedEndingAvailable, tint: part.md04.projectedEndingAvailable.hasPrefix("-") ? Palette.fail : Palette.pass)
                        MetricReadout(label: "Min Avail", value: part.md04.minAvailableQty, tint: part.md04.minAvailableQty.hasPrefix("-") ? Palette.fail : .primary)
                    }

                    if !part.md04.rows.isEmpty {
                        Divider().opacity(0.6)
                        VStack(spacing: 0) {
                            ErpTableHeader {
                                Text("Date").frame(width: 94, alignment: .leading)
                                Text("Plant").frame(width: 72, alignment: .leading)
                                Text("Element").frame(width: 120, alignment: .leading)
                                Text("Reference").frame(maxWidth: .infinity, alignment: .leading)
                                Text("Change").frame(width: 82, alignment: .trailing)
                                Text("Available").frame(width: 86, alignment: .trailing)
                            }
                            ForEach(Array(part.md04.rows.enumerated()), id: \.element.id) { idx, r in
                                ErpTableRow(index: idx, isLast: idx == part.md04.rows.count - 1) {
                                    Text(r.date).font(metrics.monoFont).foregroundStyle(theme.primaryText).frame(width: 94, alignment: .leading)
                                    Text(r.plant).font(metrics.monoFont).foregroundStyle(theme.secondaryText).frame(width: 72, alignment: .leading)
                                    Text(r.kindDisplayName).font(metrics.bodyFont).foregroundStyle(theme.primaryText).frame(width: 120, alignment: .leading)
                                    Text(r.referenceId).font(metrics.monoFont).foregroundStyle(theme.secondaryText).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                                    Text(r.changeQty).font(metrics.monoSemiboldFont).foregroundStyle(r.changeQty.hasPrefix("-") ? theme.fail : theme.pass).frame(width: 82, alignment: .trailing)
                                    Text(r.availableQty).font(metrics.monoSemiboldFont).foregroundStyle(r.availableQty.hasPrefix("-") ? theme.fail : theme.primaryText).frame(width: 86, alignment: .trailing)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func anomaliesContent(_ part: ErpPart360, theme: ErpTheme) -> some View {
        ErpCard(title: "Live SAP Shadow-Diff Anomalies Touching \(part.partId)", systemImage: "exclamationmark.shield") {
            if part.sapAnomalies.isEmpty {
                Label("Clean — zero SAP S/4HANA or Business One shadow anomalies touch \(part.partId) or its B1 aliases.", systemImage: "checkmark.seal.fill")
                    .font(metrics.bodyMediumFont)
                    .foregroundStyle(theme.pass)
            } else {
                VStack(alignment: .leading, spacing: metrics.listItemSpacing) {
                    ForEach(part.sapAnomalies) { a in
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(spacing: 6) {
                                BadgePill(a.severity.uppercased(), tint: a.severity == "critical" ? Palette.fail : Palette.warning)
                                BadgePill(a.categoryLabel, tint: Palette.marine)
                                Text(a.code).font(metrics.captionMonoFont).foregroundStyle(theme.secondaryText)
                                Spacer()
                                Text(a.entities.joined(separator: " · ")).font(metrics.captionFont).foregroundStyle(theme.secondaryText)
                            }
                            Text(a.description).font(metrics.bodyFont).foregroundStyle(theme.primaryText)
                            Text("Remediation: \(a.remediation)").font(metrics.captionFont).foregroundStyle(theme.secondaryText)
                        }
                        if a.id != part.sapAnomalies.last?.id { Divider().opacity(0.6) }
                    }
                }
            }
        }
    }
}

// MARK: - Exact-Precision Decimal, FX, Compliance & Document Formatting

/// Formats an FX rate cleanly to 4 decimal places (`0.0538`, `1.1250`, `1.0000`).
func formatFxRate(_ raw: String) -> String {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty,
        let dec = Decimal(string: trimmed, locale: Locale(identifier: "en_US_POSIX"))
    else { return raw }
    let nf = NumberFormatter()
    nf.locale = Locale(identifier: "en_US_POSIX")
    nf.numberStyle = .decimal
    nf.usesGroupingSeparator = false
    nf.decimalSeparator = "."
    nf.minimumIntegerDigits = 1
    nf.minimumFractionDigits = 4
    nf.maximumFractionDigits = 4
    nf.roundingMode = .halfUp
    return nf.string(from: NSDecimalNumber(decimal: dec)) ?? trimmed
}

/// Formats a monetary amount with `,` thousand separators and exactly 2 fractional digits.
func fmtGroupedMoney(_ raw: String, currency: String? = nil) -> String {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return raw }
    let formatted: String
    if let dec = Decimal(string: trimmed, locale: Locale(identifier: "en_US_POSIX")) {
        let nf = NumberFormatter()
        nf.locale = Locale(identifier: "en_US_POSIX")
        nf.numberStyle = .decimal
        nf.usesGroupingSeparator = true
        nf.groupingSeparator = ","
        nf.decimalSeparator = "."
        nf.minimumIntegerDigits = 1
        nf.minimumFractionDigits = 2
        nf.maximumFractionDigits = 2
        nf.roundingMode = .halfUp
        formatted = nf.string(from: NSDecimalNumber(decimal: dec)) ?? formatDecimalString(trimmed)
    } else {
        formatted = formatDecimalString(trimmed)
    }
    if let currency, !currency.isEmpty {
        return "\(formatted) \(currency)"
    }
    return formatted
}

/// Formats a raw MATDOC stock bucket identifier into a human-readable badge label and semantic tint.
func formatStockBucket(_ raw: String) -> (label: String, tint: Color, wbs: String?) {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    let lower = trimmed.lowercased()
    if lower == "unrestricted" {
        return ("Unrestricted", Palette.pass, nil)
    }
    if lower == "q_stock" || lower == "project_q_stock" {
        return ("Q-Stock", Palette.marine, nil)
    }
    if lower.hasPrefix("project_q_stock:") || lower.hasPrefix("q_stock:") {
        let wbs = trimmed.split(separator: ":", maxSplits: 1).dropFirst().first.map(String.init)
        return ("Q-Stock", Palette.marine, wbs)
    }
    if lower == "quarantine" {
        return ("Quarantine", Palette.fail, nil)
    }
    if lower == "in_transit" || lower == "intransit" || lower == "in-transit" {
        return ("In-Transit", Palette.warning, nil)
    }
    if lower == "blocked" {
        return ("Blocked", Palette.fail, nil)
    }
    if lower == "reserved" {
        return ("Reserved", Palette.marine, nil)
    }
    let fallback = trimmed
        .split(whereSeparator: { $0 == "_" || $0 == "-" })
        .map { $0.prefix(1).uppercased() + $0.dropFirst().lowercased() }
        .joined(separator: " ")
    return (fallback.isEmpty ? raw : fallback, .secondary, nil)
}

/// Color-codes APS work center utilization bars: teal (< 90%), amber/orange (>= 90%), red (overloaded days > 0).
func workCenterLoadTint(peakFiniteLoadPct: String, overloadedDays: Int) -> Color {
    if overloadedDays > 0 { return Palette.fail }
    let peak = Double(peakFiniteLoadPct.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
    return peak >= 90.0 ? Palette.warning : Palette.marine
}

/// Formats statutory compliance format slugs into crisp human-readable titles.
func formatComplianceDisplayTitle(_ raw: String) -> String {
    let cleaned = raw.trimmingCharacters(in: CharacterSet(charactersIn: "\" "))
    switch cleaned.lowercased() {
    case "mx-cfdi-4.0-xml": return "SAT CFDI 4.0 XML"
    case "mx-cfdi-4.0-pagos-2.0-xml": return "SAT CFDI 4.0 Pagos 2.0 XML"
    case "mx-cfdi-cancelacion-acuse-xml": return "MX SAT Cancellation Acuse"
    case "mx-cfdi-cancelacion-xml": return "MX SAT Cancellation Request"
    case "xrechnung-3.0-ubl-2.1": return "XRechnung 3.0 (UBL 2.1)"
    case "peppol-bis-3.0-ubl-2.1": return "Peppol BIS 3.0 (UBL 2.1)"
    case "factur-x-en16931-cii-xml": return "FR Factur-X EN 16931 CII XML"
    case "fr-fec-txt": return "FR DGFiP FEC (18-Column)"
    case "it-fatturapa-1.2.2-xml", "it-fatturapa-v1.2.2-fpr12", "it-fatturapa-v1.2.2-fpa12": return "IT FatturaPA v1.2.2 (SDI)"
    case "br-nfe-4.00-proc-xml", "br-nfe-4.00-xml", "br-sefaz-nfe-4.00-proc-xml": return "Brazil SEFAZ NF-e 4.00 XML"
    case "in-gst-einvoice-1.1-irp-signed-json", "in-gst-einvoice-1.1-json", "in-gst-einvoice-v1.1-json", "in-nic-gst-einvoice-v1.1-irp-json":
        return "India NIC GST e-Invoice v1.1 JSON"
    case "us-sales-tax-json-v1": return "US Sales Tax Invoice JSON"
    case "ussalestaxreturnjson": return "US Sales Tax Return JSON"
    case "gobdgdpdupackage": return "DE GoBD / GDPdU Archive"
    default:
        guard !cleaned.contains(" "), cleaned.contains("-") || cleaned.contains("_") else {
            return cleaned
        }
        let tokenMap: [String: String] = [
            "xml": "XML",
            "json": "JSON",
            "pdf": "PDF",
            "csv": "CSV",
            "txt": "TXT",
            "ubl": "UBL",
            "cii": "CII",
            "gst": "GST",
            "vat": "VAT",
            "irp": "IRP",
            "nic": "NIC",
            "sat": "SAT",
            "cfdi": "CFDI",
            "sefaz": "SEFAZ",
            "sdi": "SDI",
            "fec": "FEC",
            "gobd": "GoBD",
            "gdpdu": "GDPdU",
            "nfe": "NF-e",
            "einvoice": "e-Invoice",
            "fatturapa": "FatturaPA",
            "xrechnung": "XRechnung",
            "peppol": "Peppol",
            "bis": "BIS",
            "edi": "EDI",
            "x12": "X12",
            "idoc": "IDoc",
            "us": "US",
            "de": "DE",
            "mx": "MX",
            "fr": "FR",
            "it": "IT",
            "br": "Brazil",
            "in": "India",
            "eu": "EU",
            "uk": "UK",
        ]
        return cleaned
            .split(whereSeparator: { $0 == "-" || $0 == "_" })
            .map { part in
                let token = String(part)
                let lower = token.lowercased()
                if let mapped = tokenMap[lower] { return mapped }
                if token.first?.isNumber == true { return token }
                if lower.hasPrefix("v"), token.dropFirst().first?.isNumber == true { return lower }
                return token.prefix(1).uppercased() + token.dropFirst().lowercased()
            }
            .joined(separator: " ")
    }
}

/// Cleans long printable PDF card titles so they never truncate beside the PDF standard pill,
/// while moving any embedded `(S/N ...)` token onto the monospace reference row below.
func formatPrintableDocumentDisplay(_ doc: ErpCopilotsReport.PrintableDocument) -> (title: String, referenceLine: String) {
    var serialDetail: String? = nil
    if let openParen = doc.title.range(of: "(S/N ", options: .caseInsensitive),
        let closeParen = doc.title[openParen.lowerBound...].firstIndex(of: ")")
    {
        let inner = doc.title[doc.title.index(after: openParen.lowerBound)..<closeParen]
            .trimmingCharacters(in: .whitespacesAndNewlines)
        if !inner.isEmpty {
            serialDetail = inner
        }
    }

    let referenceLine: String
    if let serialDetail, !doc.referenceId.localizedCaseInsensitiveContains(serialDetail) {
        referenceLine = "\(doc.referenceId) · \(serialDetail)"
    } else {
        referenceLine = doc.referenceId
    }

    let title: String
    switch doc.kind.lowercased() {
    case "po": title = "Purchase Order"
    case "packing-slip": title = "Shipment Packing Slip"
    case "commercial-invoice": title = "Customs Commercial Invoice"
    case "coc": title = "Certificate of Conformance (CoC)"
    case "hybrid-facturx": title = "Hybrid Factur-X Invoice"
    case "traveler": title = "Shop-Floor QR Traveler"
    default:
        var stripped = doc.title
        if let openParen = stripped.range(of: "(S/N ", options: .caseInsensitive),
            let closeParen = stripped[openParen.lowerBound...].firstIndex(of: ")")
        {
            stripped.removeSubrange(openParen.lowerBound...closeParen)
        }
        if !doc.referenceId.isEmpty {
            stripped = stripped.replacingOccurrences(of: doc.referenceId, with: "")
        }
        let cleaned = stripped
            .replacingOccurrences(of: "  ", with: " ")
            .trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: "-·:")))
        title = cleaned.isEmpty ? doc.title : cleaned
    }

    return (title, referenceLine)
}

/// Formats an exact decimal string with thousand separators without floating-point rounding.
func formatDecimalString(_ raw: String) -> String {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return raw }
    let negative = trimmed.hasPrefix("-")
    let body = negative ? String(trimmed.dropFirst()) : trimmed
    let parts = body.split(separator: ".", maxSplits: 1, omittingEmptySubsequences: false)
    let intPart = String(parts[0])
    guard intPart.allSatisfy(\.isNumber), intPart.count > 3 else { return trimmed }
    var grouped = ""
    let chars = Array(intPart)
    for (idx, ch) in chars.enumerated() {
        if idx > 0 && (chars.count - idx) % 3 == 0 {
            grouped.append(",")
        }
        grouped.append(ch)
    }
    let prefix = negative ? "-" : ""
    if parts.count == 2 {
        return "\(prefix)\(grouped).\(parts[1])"
    }
    return "\(prefix)\(grouped)"
}

private func formatCompactJson(_ value: JSONValue) -> String {
    switch value {
    case .null: return "null"
    case .bool(let b): return b ? "true" : "false"
    case .number(let n): return n.rounded() == n ? "\(Int(n))" : "\(n)"
    case .string(let s): return s
    case .array(let arr):
        return "[" + arr.map(formatCompactJson).joined(separator: ", ") + "]"
    case .object(let dict):
        return dict.keys.sorted().map { "\($0): \(formatCompactJson(dict[$0] ?? .null))" }.joined(separator: " · ")
    }
}

// MARK: - Reusable Calibrated Native macOS Components

private enum ErpButtonTone {
    case accent
    case pass
    case fail
    case neutral
}

private struct ErpActionButtonStyle: ButtonStyle {
    let tone: ErpButtonTone
    let prominent: Bool

    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    func makeBody(configuration: Configuration) -> some View {
        let theme = ErpTheme(scheme: colorScheme)
        let isDense = metrics.density == .dense

        let bg: Color = {
            if prominent {
                switch tone {
                case .accent: return theme.prominentAccentFill
                case .pass: return theme.prominentPassFill
                case .fail: return theme.prominentFailFill
                case .neutral: return theme.isDark ? Color.white.opacity(0.16) : Color.black.opacity(0.08)
                }
            }
            switch tone {
            case .accent: return theme.accent.opacity(theme.isDark ? 0.14 : 0.08)
            case .pass: return theme.pass.opacity(theme.isDark ? 0.14 : 0.08)
            case .fail: return theme.fail.opacity(theme.isDark ? 0.14 : 0.08)
            case .neutral: return theme.isDark ? Color.white.opacity(0.06) : Color.black.opacity(0.04)
            }
        }()

        let fg: Color = {
            if prominent {
                return tone == .neutral ? theme.primaryText : Color.white
            }
            switch tone {
            case .accent: return theme.accent
            case .pass: return theme.pass
            case .fail: return theme.fail
            case .neutral: return theme.primaryText
            }
        }()

        let stroke: Color = {
            if prominent {
                return theme.isDark ? Color.white.opacity(0.18) : Color.black.opacity(0.08)
            }
            switch tone {
            case .accent: return theme.accent.opacity(0.35)
            case .pass: return theme.pass.opacity(0.35)
            case .fail: return theme.fail.opacity(0.38)
            case .neutral: return theme.cardBorder
            }
        }()

        return configuration.label
            .font(.system(size: isDense ? 11 : 12, weight: .semibold))
            .foregroundStyle(fg)
            .padding(.horizontal, isDense ? 8 : 10)
            .padding(.vertical, isDense ? 4 : 5.5)
            .background(bg.opacity(configuration.isPressed ? 0.78 : 1.0), in: .rect(cornerRadius: 6.5))
            .overlay(
                RoundedRectangle(cornerRadius: 6.5)
                    .strokeBorder(stroke, lineWidth: 1)
            )
            .contentShape(RoundedRectangle(cornerRadius: 6.5))
    }
}

private struct PartIdLinkButton: View {
    let partId: String
    let action: () -> Void
    @State private var isHovering = false
    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        Button(action: action) {
            HStack(spacing: 4) {
                Text(partId)
                    .font(metrics.monoSemiboldFont)
                    .underline(isHovering, color: theme.accent)
                    .lineLimit(1)
                Image(systemName: "arrow.up.right.square")
                    .font(.system(size: max(metrics.monoSize - 3, 8.5), weight: .medium))
                    .opacity(isHovering ? 1.0 : 0.65)
            }
            .foregroundStyle(theme.accent)
            .padding(.horizontal, 4)
            .padding(.vertical, 1)
            .background(isHovering ? theme.accent.opacity(theme.isDark ? 0.16 : 0.09) : .clear, in: .rect(cornerRadius: 4))
        }
        .buttonStyle(.plain)
        .onHover { isHovering = $0 }
        .pointerStyle(.link)
        .help("Inspect Material Master 360° (MM03 · CS03 · CS15 · MATDOC · MD04) for \(partId)")
    }
}

private struct ErpTableHeader<Content: View>: View {
    @ViewBuilder let content: Content
    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                content
            }
            .font(metrics.columnHeaderFont)
            .foregroundStyle(theme.secondaryText)
            .padding(.horizontal, metrics.rowHorizontalPadding)
            .padding(.vertical, metrics.headerVerticalPadding)

            Rectangle()
                .fill(theme.dividerColor(density: metrics.density))
                .frame(height: 1)
        }
    }
}

private struct ErpTableRow<Content: View>: View {
    let index: Int
    var isLast: Bool = false
    var showDivider: Bool = true
    @ViewBuilder let content: Content

    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                content
            }
            .padding(.horizontal, metrics.rowHorizontalPadding)
            .padding(.vertical, metrics.rowVerticalPadding)
            .frame(minHeight: metrics.minRowHeight, alignment: .center)
            .background(index % 2 == 1 ? theme.zebraFill(metrics: metrics) : Color.clear)

            if showDivider && !isLast {
                Rectangle()
                    .fill(theme.dividerColor(density: metrics.density))
                    .frame(height: 1)
            }
        }
    }
}

private struct ErpCard<Content: View>: View {
    let title: String
    let systemImage: String
    @ViewBuilder let content: Content

    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        VStack(alignment: .leading, spacing: metrics.cardInnerSpacing) {
            Label(title, systemImage: systemImage)
                .font(metrics.headlineFont)
                .foregroundStyle(theme.primaryText)
            content
        }
        .padding(metrics.cardPadding)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.cardBackground, in: .rect(cornerRadius: metrics.cardCornerRadius))
        .overlay(
            RoundedRectangle(cornerRadius: metrics.cardCornerRadius)
                .strokeBorder(theme.cardBorder, lineWidth: 1)
        )
        .shadow(color: theme.isDark ? .clear : Color.black.opacity(0.03), radius: 3, y: 1)
    }
}

private struct KpiCard: View {
    let title: String
    let value: String
    let subtitle: String
    let tint: Color

    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        let resolvedTint = theme.resolve(tint)
        let isDense = metrics.density == .dense

        VStack(alignment: .leading, spacing: isDense ? 2 : 5) {
            Text(title)
                .font(.system(size: metrics.kpiTitleSize, weight: .semibold))
                .foregroundStyle(theme.secondaryText)
                .lineLimit(1)
            Text(value)
                .font(.system(size: metrics.kpiValueSize, weight: .semibold))
                .numberRole()
                .foregroundStyle(resolvedTint)
                .lineLimit(1)
                .minimumScaleFactor(0.85)
            Text(subtitle)
                .font(.system(size: metrics.kpiSubtitleSize))
                .foregroundStyle(theme.secondaryText)
                .lineLimit(1)
        }
        .padding(metrics.kpiCardPadding)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.cardBackground, in: .rect(cornerRadius: metrics.cardCornerRadius))
        .overlay(
            RoundedRectangle(cornerRadius: metrics.cardCornerRadius)
                .strokeBorder(theme.cardBorder, lineWidth: 1)
        )
        .shadow(color: theme.isDark ? .clear : Color.black.opacity(0.025), radius: 2, y: 1)
    }
}

private struct MetricReadout: View {
    let label: String
    let value: String
    var tint: Color = .primary

    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        let resolvedTint = tint == .primary ? theme.primaryText : theme.resolve(tint)
        VStack(alignment: .leading, spacing: metrics.density == .dense ? 1 : 3) {
            Text(label)
                .font(metrics.captionFont)
                .foregroundStyle(theme.secondaryText)
            Text(value)
                .font(metrics.monoSemiboldFont)
                .numberRole()
                .foregroundStyle(resolvedTint)
                .textSelection(.enabled)
        }
    }
}

private struct BadgePill: View {
    let text: String
    let tint: Color

    @Environment(\.erpMetrics) private var metrics
    @Environment(\.colorScheme) private var colorScheme

    init(_ text: String, tint: Color) {
        self.text = text
        self.tint = tint
    }

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        let resolved = theme.resolve(tint)
        Text(text)
            .font(.system(size: metrics.badgeFontSize, weight: .semibold))
            .lineLimit(1)
            .foregroundStyle(resolved)
            .padding(.horizontal, metrics.badgeHorizontalPadding)
            .padding(.vertical, metrics.badgeVerticalPadding)
            .background(resolved.opacity(theme.isDark ? 0.18 : 0.11), in: .capsule)
            .overlay(
                Capsule()
                    .strokeBorder(resolved.opacity(theme.isDark ? 0.34 : 0.24), lineWidth: 0.75)
            )
    }
}

private struct FilterChipButton: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.erpMetrics) private var metrics
    let title: String
    let tint: Color
    let isSelected: Bool
    let action: () -> Void

    var body: some View {
        let theme = ErpTheme(scheme: colorScheme)
        let resolved = theme.resolve(tint)
        let selectedFill: Color = {
            if tint == Palette.marine { return theme.prominentAccentFill }
            if tint == Palette.pass { return theme.prominentPassFill }
            if tint == Palette.fail { return theme.prominentFailFill }
            return resolved
        }()

        Button(action: action) {
            Text(title)
                .font(.system(size: metrics.badgeFontSize, weight: isSelected ? .semibold : .medium))
                .lineLimit(1)
                .foregroundStyle(isSelected ? Color.white : resolved)
                .padding(.horizontal, metrics.badgeHorizontalPadding + 1)
                .padding(.vertical, metrics.badgeVerticalPadding + 1)
                .background(
                    isSelected ? selectedFill : resolved.opacity(theme.isDark ? 0.15 : 0.10),
                    in: .capsule
                )
                .overlay(
                    Capsule()
                        .strokeBorder(isSelected ? selectedFill : resolved.opacity(0.32), lineWidth: 1)
                )
        }
        .buttonStyle(.plain)
        .contentShape(Capsule())
    }
}

/// Compact wrapping horizontal layout for pill chips so items size naturally without grid gaps.
private struct FlowWrapLayout: Layout {
    var spacing: CGFloat = 6
    var lineSpacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let maxWidth = proposal.width ?? .infinity
        var currentX: CGFloat = 0
        var currentY: CGFloat = 0
        var lineHeight: CGFloat = 0
        var totalWidth: CGFloat = 0

        for view in subviews {
            let size = view.sizeThatFits(.unspecified)
            if currentX > 0 && currentX + size.width > maxWidth {
                currentX = 0
                currentY += lineHeight + lineSpacing
                lineHeight = 0
            }
            currentX += size.width + spacing
            lineHeight = max(lineHeight, size.height)
            totalWidth = max(totalWidth, currentX - spacing)
        }
        return CGSize(width: min(totalWidth, maxWidth), height: currentY + lineHeight)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var currentX = bounds.minX
        var currentY = bounds.minY
        var lineHeight: CGFloat = 0

        for view in subviews {
            let size = view.sizeThatFits(.unspecified)
            if currentX > bounds.minX && currentX + size.width > bounds.maxX {
                currentX = bounds.minX
                currentY += lineHeight + lineSpacing
                lineHeight = 0
            }
            view.place(
                at: CGPoint(x: currentX, y: currentY),
                proposal: ProposedViewSize(width: size.width, height: size.height)
            )
            currentX += size.width + spacing
            lineHeight = max(lineHeight, size.height)
        }
    }
}

private struct BrowserLaunchSheet: View {
    let url: URL
    let command: String
    let retry: () async -> Void
    let dismiss: () -> Void
    @State private var checking = false
    @State private var tried = false

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            Label("Open Operations in Browser", systemImage: "globe")
                .font(.title3.weight(.semibold))
            Text("Run this command in Terminal, then try again to open this workspace in your browser.")
                .font(.callout)
                .foregroundStyle(.secondary)
            Text(command)
                .font(.callout.monospaced())
                .textSelection(.enabled)
                .padding(Spacing.s)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(.quinary, in: .rect(cornerRadius: 6))
            if tried && !checking {
                Text("This workspace isn’t available at \(url.absoluteString) yet.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            HStack {
                CopyButton("Copy Command", text: command)
                Spacer()
                Button(checking ? "Checking…" : "Try Again") {
                    checking = true
                    Task {
                        await retry()
                        checking = false
                        tried = true
                    }
                }
                .disabled(checking)
                .buttonStyle(ErpActionButtonStyle(tone: .accent, prominent: true))
                Button("Close", action: dismiss)
                    .buttonStyle(ErpActionButtonStyle(tone: .neutral, prominent: false))
            }
        }
        .padding(Spacing.xl)
        .frame(width: 520)
    }
}
