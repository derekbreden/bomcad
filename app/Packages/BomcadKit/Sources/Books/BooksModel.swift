import AppKit
import Design
import Engine
import Foundation
import Observation

/// Live owner-facing Books state model backed strictly by `books.*` FFI operations
/// (`bomcad_books::dispatch_json` over `bomcad-finance`, `bomcad-ledger`, and private SQLite).
@MainActor
@Observable
public final class BooksModel {
    public let projectRoot: String
    public let isStandalone: Bool
    public private(set) var availableProjectRoot: String?
    @ObservationIgnored private var selectionID = UUID()
    @ObservationIgnored private var refreshID = UUID()
    @ObservationIgnored private var bankingID = UUID()
    @ObservationIgnored public var requests: Requests
    @ObservationIgnored private let registry: BooksVaultRegistry
    @ObservationIgnored private let defaults: UserDefaults

    public var vaultPath: String? {
        didSet { if oldValue != vaultPath { clearCompany() } }
    }
    public var section: BooksSection = .review {
        didSet {
            if oldValue != section {
                pendingSignOff = nil
                presentedEvidence = nil
            }
        }
    }
    public var asOfDate: String = BooksModel.todayISO() {
        didSet {
            if oldValue != asOfDate {
                clearPeriod()
                statusBanner = nil
            }
        }
    }
    public var basis: BooksAccountingBasis = .accrual {
        didSet { if oldValue != basis { financialStatements = nil } }
    }
    public var selectedReconcileAccount: String = "1100" {
        didSet {
            if oldValue != selectedReconcileAccount {
                bankingID = UUID()
                statementLines = []
                reconciliation = nil
                lastStatementImportSummary = nil
                pendingSignOff = nil
            }
        }
    }
    public var ownerActor: String {
        didSet { registry.ownerActor = ownerActor }
    }

    public var density: BooksDensity {
        didSet { defaults.set(density.rawValue, forKey: BooksDensity.defaultsKey) }
    }

    public var appearance: BooksAppearance {
        didSet { defaults.set(appearance.rawValue, forKey: BooksAppearance.defaultsKey) }
    }

    // Live loaded payloads (no hardcoded case results or fake defaults)
    public private(set) var vaultSummary: Loadable<BooksVaultSummary>? = nil
    public private(set) var dashboard: JSONValue? = nil
    public private(set) var periodStatus: String = "unavailable"
    public private(set) var reviewAlerts: [String] = []
    public private(set) var accounts: [BooksAccountRecord] = []
    public private(set) var bills: [BooksVendorBillRow] = []
    public private(set) var billsGlTieOut: String? = nil
    public private(set) var invoices: [BooksCustomerInvoiceRow] = []
    public private(set) var invoicesGlTieOut: String? = nil
    public private(set) var buildMargins: [BooksBuildMarginRow] = []
    public private(set) var stockRows: [BooksStockRow] = []
    public private(set) var stockGlTieOut: String? = nil
    public private(set) var statementLines: [BooksStatementLineRow] = []
    public private(set) var reconciliation: BooksReconciliationView? = nil
    public private(set) var receipts: [BooksReceiptRow] = []
    public private(set) var financialStatements: JSONValue? = nil
    public private(set) var futureQuotes: [BooksFutureQuoteView] = []
    public private(set) var lastTaxQuote: BooksBoundedTaxQuoteView? = nil
    public private(set) var lastExportReport: BooksExportVaultReport? = nil
    public private(set) var lastRestoreReport: BooksRestoreVaultReport? = nil
    public private(set) var lastAccountantExport: JSONValue? = nil
    public var lastCloseReport: JSONValue? = nil
    public var lastStatementImportSummary: String? = nil

    public private(set) var isRefreshing = false
    public var statusBanner: String? = nil
    public var errorBanner: String? = nil

    // Owner-chosen evidence sheet (never auto-opened)
    public var presentedEvidence: BooksEvidenceItem? = nil
    // Pending sign-off confirmation
    public var pendingSignOff: BooksSignOffRequest? {
        didSet { if pendingSignOff == nil { pendingSignOffHandler = nil } }
    }
    var showingSetup = false
    @ObservationIgnored private var pendingSignOffHandler: ((_ actor: String, _ note: String) async throws -> Void)?

    public init(
        projectRoot: String,
        requests: Requests,
        registry: BooksVaultRegistry = .shared,
        defaults: UserDefaults = .standard,
        isStandalone: Bool = false,
        linkedProjectRoot: String? = nil,
        initialVaultPath: String? = nil
    ) {
        let root = FolderPath.standard(projectRoot)
        self.projectRoot = root
        self.isStandalone = isStandalone
        self.requests = requests
        self.registry = registry
        self.defaults = defaults
        self.ownerActor = registry.ownerActor
        self.density = BooksDensity(rawValue: defaults.string(forKey: BooksDensity.defaultsKey) ?? "") ?? .comfortable
        self.appearance = BooksAppearance(rawValue: defaults.string(forKey: BooksAppearance.defaultsKey) ?? "") ?? .system
        self.vaultPath = initialVaultPath
            ?? linkedProjectRoot.flatMap { registry.linkedVaultPath(forProjectRoot: $0) }
            ?? registry.linkedVaultPath(forProjectRoot: root)
        setAvailableProjectRoot(linkedProjectRoot ?? (isStandalone ? nil : root))
    }

    public func setAvailableProjectRoot(_ path: String?) {
        guard let path, path.hasPrefix("/"), !(isStandalone && FolderPath.standard(path) == projectRoot),
              !Self.isInternalFolder(path) else {
            availableProjectRoot = nil
            return
        }
        availableProjectRoot = FolderPath.standard(path)
    }

    private static func isInternalFolder(_ path: String) -> Bool {
        FolderPath.standard(path).hasSuffix("/Application Support/Bomcad/BooksWorkspace")
    }

    /// A remembered company for a window does not imply a CAD link in that company's records.
    public var linkedProjectRoot: String? {
        guard let path = vaultSummary?.value?.meta.linkedCadProject, path.hasPrefix("/"),
              !Self.isInternalFolder(path) else { return nil }
        let root = FolderPath.standard(path)
        guard !isStandalone || root != projectRoot else { return nil }
        return root
    }

    public static func todayISO() -> String {
        let formatter = DateFormatter()
        formatter.calendar = Calendar(identifier: .gregorian)
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone.current
        formatter.dateFormat = "yyyy-MM-dd"
        return formatter.string(from: Date())
    }

    /// Parses `(year, month, monthStartISO)` from `asOfDate` (`YYYY-MM-DD`).
    public var asOfPeriodParts: (year: Int, month: Int, monthStart: String)? {
        let pieces = asOfDate.trimmingCharacters(in: .whitespacesAndNewlines).split(separator: "-")
        guard pieces.count == 3,
              let year = Int(pieces[0]),
              let month = Int(pieces[1]),
              (1...12).contains(month)
        else { return nil }
        return (year, month, String(format: "%04d-%02d-01", year, month))
    }

    public var currency: String {
        vaultSummary?.value?.meta.currency ?? "USD"
    }

    public var activityMonthEnds: [String] {
        let dates = statementLines.map(\.date) + invoices.map(\.date)
            + bills.map(\.date) + buildMargins.compactMap(\.date)
        let months = Set(dates.filter { $0.count == 10 }.map { String($0.prefix(7)) })
        let calendar = Calendar(identifier: .gregorian)
        return months.compactMap { month -> String? in
            let parts = month.split(separator: "-")
            guard parts.count == 2, let year = Int(parts[0]), let number = Int(parts[1]),
                  (1...12).contains(number),
                  let start = calendar.date(from: DateComponents(year: year, month: number, day: 1)),
                  let end = calendar.range(of: .day, in: .month, for: start)?.count else { return nil }
            return "\(month)-\(end)"
        }.sorted(by: >)
    }

    public var recentVaults: [BooksVaultRegistry.SavedVault] {
        registry.recentVaults()
    }

    public func requestSignOff(
        _ request: BooksSignOffRequest,
        action: @escaping (_ actor: String, _ note: String) async throws -> Void
    ) {
        guard vaultSummary?.value != nil, dashboard != nil else { return }
        pendingSignOffHandler = action
        pendingSignOff = request
    }

    public func executePendingSignOff(requestID: UUID, actor: String, note: String) async throws {
        guard pendingSignOff?.id == requestID, let handler = pendingSignOffHandler else {
            throw CancellationError()
        }
        pendingSignOffHandler = nil
        do {
            try await handler(actor, note)
            if pendingSignOff?.id == requestID { pendingSignOff = nil }
        } catch {
            if pendingSignOff?.id == requestID { pendingSignOffHandler = handler }
            throw error
        }
    }

    // MARK: - Company folders

    public func createBlankVault(
        at url: URL,
        companyCode: String,
        legalName: String,
        currency: String = "USD",
        fiscalStartMonth: Int = 1,
        linkCurrentProject: Bool = true
    ) async throws {
        let stdPath = FolderPath.standard(url.path(percentEncoded: false))
        let accessing = url.startAccessingSecurityScopedResource()
        defer { if accessing { url.stopAccessingSecurityScopedResource() } }

        var args: [String: JSONValue] = [
            "vault_path": .string(stdPath),
            "company_code": .string(companyCode.trimmingCharacters(in: .whitespacesAndNewlines)),
            "legal_name": .string(legalName.trimmingCharacters(in: .whitespacesAndNewlines)),
            "currency": .string(currency.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()),
            "fiscal_year_start_month": .number(Double(fiscalStartMonth)),
        ]
        let link = linkCurrentProject ? availableProjectRoot : nil
        if let link { args["linked_cad_project"] = .string(link) }
        let summary: BooksVaultSummary = try await callBooks("books.vault.create", args)
        vaultPath = FolderPath.standard(summary.vaultPath)
        remember(summary, at: url)
        if let link, link != projectRoot {
            registry.link(vaultPath: summary.vaultPath, toProjectRoot: link)
        }
        statusBanner = "Created books for \(summary.meta.legalName)."
        await refreshAll()
    }

    private func remember(_ summary: BooksVaultSummary, at url: URL) {
        vaultSummary = .loaded(summary)
        registry.record(
            vaultURL: url, companyName: summary.meta.legalName,
            companyCode: summary.meta.companyCode, currency: summary.meta.currency
        )
        registry.link(vaultPath: summary.vaultPath, toProjectRoot: projectRoot)
        showingSetup = false
    }

    public func openVault(at url: URL) async {
        let accessing = url.startAccessingSecurityScopedResource()
        defer { if accessing { url.stopAccessingSecurityScopedResource() } }
        let path = FolderPath.standard(url.path(percentEncoded: false))
        if vaultPath == path { clearCompany() } else { vaultPath = path }
        vaultSummary = .loading
        await refreshAll(opening: url)
    }

    public func openVault(path: String) async {
        await openVault(at: URL(fileURLWithPath: registry.ensureAccessible(path: path), isDirectory: true))
    }

    public func detachVault() {
        registry.unlinkProjectRoot(projectRoot)
        vaultPath = nil
    }

    private func clearCompany() {
        selectionID = UUID()
        vaultSummary = nil
        clearPeriod()
        selectedReconcileAccount = "1100"
        showingSetup = false
        lastExportReport = nil
        lastRestoreReport = nil
        lastAccountantExport = nil
        errorBanner = nil
        statusBanner = nil
    }

    private func clearPeriod() {
        refreshID = UUID()
        bankingID = UUID()
        isRefreshing = false
        pendingSignOff = nil
        presentedEvidence = nil
        lastCloseReport = nil
        lastStatementImportSummary = nil
        dashboard = nil
        periodStatus = "unavailable"
        reviewAlerts = []
        accounts = []
        bills = []
        billsGlTieOut = nil
        invoices = []
        invoicesGlTieOut = nil
        buildMargins = []
        stockRows = []
        stockGlTieOut = nil
        statementLines = []
        reconciliation = nil
        receipts = []
        financialStatements = nil
        futureQuotes = []
        lastTaxQuote = nil
    }

    // MARK: - Reporting period

    public func refreshAll() async {
        await refreshAll(opening: nil)
    }

    private func refreshAll(opening url: URL?) async {
        guard let vaultPath else { return }
        let id = UUID()
        refreshID = id
        isRefreshing = true
        defer { if refreshID == id { isRefreshing = false } }
        errorBanner = nil

        let base: [String: JSONValue] = ["vault_path": .string(vaultPath)]
        let withDate: [String: JSONValue] = [
            "vault_path": .string(vaultPath),
            "as_of": .string(asOfDate),
        ]

        do {
            let summary: BooksVaultSummary = try await callBooks("books.vault.summary", base)
            guard refreshID == id else { return }
            guard FolderPath.standard(summary.vaultPath) == vaultPath else {
                throw EngineError(code: "invalid_vault", message: "The company folder does not match the one you selected.")
            }
            if let previous = vaultSummary?.value, previous.meta.vaultId != summary.meta.vaultId {
                throw EngineError(code: "changed_vault", message: "A different company now occupies this folder. Open it again to review its records.")
            }
            if let url {
                remember(summary, at: url)
            } else {
                vaultSummary = .loaded(summary)
            }
        } catch {
            guard refreshID == id else { return }
            clearPeriod()
            vaultSummary = .failed(EngineError(error))
            errorBanner = EngineError(error).description
            return
        }

        do {
            let dash: JSONValue = try await callBooks("books.dashboard", withDate)
            guard refreshID == id else { return }
            dashboard = dash
            periodStatus = dash.value(for: "period_status")?.string ?? "unavailable"
            reviewAlerts = dash.value(for: "review_alerts")?.array?.compactMap(\.string) ?? []

            // Hydrate accounts directly from live dashboard
            if let rawAccts = dash.value(for: "accounts") {
                accounts = decodeAccountList(rawAccts)
            }

            // Hydrate bills + GL 2100 tie-out
            if let vb = dash.value(for: "vendor_bills") {
                let arr = vb.value(for: "bills")?.array ?? []
                bills = arr.enumerated().map { BooksVendorBillRow.from($0.element, index: $0.offset) }
                billsGlTieOut = vb.value(for: "gl_ap_balance")?.decimalString
            }

            // Hydrate invoices + GL 1200 tie-out
            if let ci = dash.value(for: "customer_invoices") {
                let arr = ci.value(for: "invoices")?.array ?? []
                invoices = arr.enumerated().map { BooksCustomerInvoiceRow.from($0.element, index: $0.offset) }
                invoicesGlTieOut = ci.value(for: "gl_ar_balance")?.decimalString
            }

            // Hydrate builds joined with margin_traces (part, lot, revision, serials, cost, sale, margin)
            let rawBuilds = dash.value(for: "builds")?.array ?? []
            var buildMetaByWo: [String: (date: String?, totalCost: String?)] = [:]
            for b in rawBuilds {
                if let wo = b.value(for: "work_order_id")?.string {
                    buildMetaByWo[wo] = (b.value(for: "date")?.string, b.value(for: "total_material_cost")?.decimalString)
                }
            }
            let traces = dash.value(for: "margin_traces")?.array ?? []
            if !traces.isEmpty {
                buildMargins = traces.enumerated().map { idx, t in
                    let wo = t.value(for: "work_order_id")?.string ?? ""
                    let meta = buildMetaByWo[wo]
                    return BooksBuildMarginRow.fromTrace(t, date: meta?.date, totalMaterialCost: meta?.totalCost, index: idx)
                }
            } else {
                buildMargins = rawBuilds.enumerated().map { BooksBuildMarginRow.fromBuild($0.element, index: $0.offset) }
            }

            // Hydrate live StockLedger positions + GL inventory tie-out
            if let st = dash.value(for: "stock") {
                let arr = st.value(for: "positions")?.array ?? []
                stockRows = arr.enumerated().map { BooksStockRow.from($0.element, index: $0.offset) }
                stockGlTieOut = st.value(for: "gl_inventory_balance")?.decimalString
            }

            // Hydrate receipts inbox
            if let rcpts = dash.value(for: "receipts_inbox")?.array {
                receipts = rcpts.enumerated().map { BooksReceiptRow.from($0.element, index: $0.offset) }
            }

            // Hydrate saved isolated future quote comparisons
            if let quotes = dash.value(for: "future_quotes")?.array {
                futureQuotes = quotes.map { BooksFutureQuoteView.from($0) }
            }
        } catch {
            guard refreshID == id else { return }
            clearPeriod()
            errorBanner = EngineError(error).description
            return
        }

        await refreshReconciliationAndStatements()
        guard refreshID == id else { return }

        // Load financial statements using exact `from`, `to`, `basis` parameters
        var stmtArgs: [String: JSONValue] = [
            "vault_path": .string(vaultPath),
            "to": .string(asOfDate),
            "basis": .string(basis.rawValue),
        ]
        if let parts = asOfPeriodParts {
            stmtArgs["from"] = .string(parts.monthStart)
        }
        do {
            let statements: JSONValue = try await callBooks("books.reports.statements", stmtArgs)
            guard refreshID == id else { return }
            financialStatements = statements
        } catch {
            guard refreshID == id else { return }
            financialStatements = nil
            errorBanner = EngineError(error).description
        }
    }

    public func refreshReconciliationAndStatements() async {
        guard let vaultPath else { return }
        let id = UUID()
        bankingID = id
        var arguments: [String: JSONValue] = [
            "vault_path": .string(vaultPath),
            "account_code": .string(selectedReconcileAccount),
        ]
        do {
            let lines: JSONValue = try await callBooks("books.statements.list", arguments)
            guard bankingID == id else { return }
            arguments["cutoff_date"] = .string(asOfDate)
            let status: JSONValue = try await callBooks("books.reconcile.status", arguments)
            guard bankingID == id else { return }
            statementLines = (lines.array ?? []).enumerated().map { BooksStatementLineRow.from($0.element, index: $0.offset) }
            reconciliation = BooksReconciliationView.from(status)
        } catch {
            guard bankingID == id else { return }
            statementLines = []
            reconciliation = nil
            errorBanner = EngineError(error).description
        }
    }

    // MARK: - Signed-Off Mutations (Thin Forwarders to Live Books Engine)

    public func performSignedOp(
        _ op: String,
        arguments: [String: JSONValue],
        actor: String,
        successMessage: String
    ) async throws -> JSONValue {
        guard let vaultPath, vaultSummary?.value != nil, dashboard != nil else {
            throw EngineError(code: "bad_request", message: "Open a company and load its records first.")
        }
        let selection = selectionID
        var payload = arguments
        payload["vault_path"] = .string(vaultPath)
        payload["sign_off"] = BooksActionSignOff(confirmed: true, actorId: actor, displayName: actor, role: "admin").json
        let reply: JSONValue = try await callBooks(op, payload)
        statusBanner = successMessage
        errorBanner = nil
        await refreshAll()
        guard selection == selectionID else { throw CancellationError() }
        return reply
    }

    public func evaluateFutureQuote(
        proposalId: String,
        date: String,
        baselineWorkOrderId: String,
        proposedRevision: String,
        proposedPartId: String,
        plannedUnits: String,
        proposedUnitPrice: String,
        physicalFitStatus: String,
        notes: String,
        actor: String
    ) async throws -> BooksFutureQuoteView {
        let reply = try await performSignedOp(
            "books.quote.compare",
            arguments: [
                "proposal_id": .string(proposalId),
                "date": .string(date),
                "baseline_work_order_id": .string(baselineWorkOrderId),
                "proposed_revision": .string(proposedRevision),
                "proposed_part_id": .string(proposedPartId),
                "planned_units": .string(plannedUnits),
                "proposed_unit_price": .string(proposedUnitPrice),
                "physical_fit_status": .string(physicalFitStatus),
                "notes": .string(notes),
            ],
            actor: actor,
            successMessage: "Evaluated isolated \(proposedRevision) quote without altering posted books."
        )
        return BooksFutureQuoteView.from(reply)
    }

    public func calculateBoundedUsTax(
        date: String,
        state: String,
        city: String,
        postalCode: String,
        subtotal: String,
        nexusStates: [String]
    ) async throws -> BooksBoundedTaxQuoteView {
        guard let vaultPath else {
            throw EngineError(code: "bad_request", message: "Open a Books vault first.")
        }
        let reply: JSONValue = try await callBooks("books.tax.quote", [
            "vault_path": .string(vaultPath),
            "date": .string(date),
            "ship_to_state": .string(state),
            "ship_to_city": .string(city),
            "ship_to_postal_code": .string(postalCode),
            "subtotal": .string(subtotal),
            "nexus_states": .array(nexusStates.map(JSONValue.string)),
        ])
        let quote = BooksBoundedTaxQuoteView.from(reply)
        lastTaxQuote = quote
        return quote
    }

    public func exportVaultBackup(to destURL: URL) async throws {
        guard let vaultPath else {
            throw EngineError(code: "bad_request", message: "Open a Books vault first.")
        }
        let accessing = destURL.startAccessingSecurityScopedResource()
        defer { if accessing { destURL.stopAccessingSecurityScopedResource() } }
        let destPath = FolderPath.standard(destURL.path(percentEncoded: false))
        let report: BooksExportVaultReport = try await callBooks("books.vault.export", [
            "vault_path": .string(vaultPath),
            "dest_path": .string(destPath),
        ])
        lastExportReport = report
        statusBanner = "Exported verified vault backup (\(report.manifest.eventCount) events)."
        errorBanner = nil
    }

    public func restoreVaultBackup(archiveURL: URL, to destURL: URL) async throws {
        let a1 = archiveURL.startAccessingSecurityScopedResource()
        let a2 = destURL.startAccessingSecurityScopedResource()
        defer {
            if a1 { archiveURL.stopAccessingSecurityScopedResource() }
            if a2 { destURL.stopAccessingSecurityScopedResource() }
        }
        let archivePath = FolderPath.standard(archiveURL.path(percentEncoded: false))
        let destPath = FolderPath.standard(destURL.path(percentEncoded: false))
        let report: BooksRestoreVaultReport = try await callBooks("books.vault.restore", [
            "archive_path": .string(archivePath),
            "dest_path": .string(destPath),
        ])
        await openVault(at: destURL)
        guard vaultPath == FolderPath.standard(report.restoredVaultPath), vaultSummary?.value != nil else { return }
        lastRestoreReport = report
        statusBanner = "Restored and verified \(report.verifiedFileCount) files."
    }

    public func exportAccountantPackage(to destDirURL: URL) async throws {
        guard let vaultPath else {
            throw EngineError(code: "bad_request", message: "Open a Books vault first.")
        }
        let accessing = destDirURL.startAccessingSecurityScopedResource()
        defer { if accessing { destDirURL.stopAccessingSecurityScopedResource() } }
        let destPath = FolderPath.standard(destDirURL.path(percentEncoded: false))
        var args: [String: JSONValue] = [
            "vault_path": .string(vaultPath),
            "dest_dir": .string(destPath),
            "to": .string(asOfDate),
        ]
        if let parts = asOfPeriodParts {
            args["from"] = .string(parts.monthStart)
        }
        let reply: JSONValue = try await callBooks("books.export.accountant", args)
        lastAccountantExport = reply
        statusBanner = "Exported accountant package to \(destDirURL.lastPathComponent)."
        errorBanner = nil
    }

    // MARK: - Owner-Chosen Evidence Opening (Never Auto-Opened)

    public func openAttachmentEvidence(attachmentId: String, title: String) async {
        guard let vaultPath else { return }
        do {
            let reply: JSONValue = try await callBooks("books.attachments.read", [
                "vault_path": .string(vaultPath),
                "attachment_id": .string(attachmentId),
            ])
            let meta = reply.value(for: "meta")
            let b64 = reply.value(for: "content_base64")?.string ?? ""
            let rawBytes = Data(base64Encoded: b64) ?? Data()
            let filename = meta?.value(for: "filename")?.string ?? "\(attachmentId).bin"
            let mime = meta?.value(for: "mime_type")?.string ?? "application/octet-stream"
            let sha = meta?.value(for: "sha256")?.string
            let relPath = meta?.value(for: "relative_path")?.string
            let fullPath = relPath.map { URL(fileURLWithPath: vaultPath).appendingPathComponent($0).path }
            presentedEvidence = BooksEvidenceItem(
                id: attachmentId,
                title: title,
                subtitle: "Private vault attachment (opened on request)",
                filename: filename,
                contentType: mime,
                data: rawBytes,
                sha256: sha,
                sourcePath: fullPath
            )
        } catch is CancellationError {
        } catch {
            errorBanner = "Couldn't open evidence: \(EngineError(error).description)"
        }
    }

    public func openInvoicePDFEvidence(invoiceId: String) async {
        guard let vaultPath else { return }
        do {
            let reply: JSONValue = try await callBooks("books.invoices.pdf", [
                "vault_path": .string(vaultPath),
                "invoice_id": .string(invoiceId),
            ])
            let b64 = reply.value(for: "pdf_base64")?.string ?? ""
            guard let bytes = Data(base64Encoded: b64), !bytes.isEmpty else {
                errorBanner = "Invoice PDF reply was empty."
                return
            }
            let filename = reply.value(for: "filename")?.string ?? "invoice-\(invoiceId).pdf"
            presentedEvidence = BooksEvidenceItem(
                id: "pdf:\(invoiceId)",
                title: "Customer Invoice \(invoiceId)",
                subtitle: "Rendered directly by bomcad-docs-pdf from posted invoice",
                filename: filename,
                contentType: "application/pdf",
                data: bytes,
                sha256: nil
            )
        } catch is CancellationError {
        } catch {
            errorBanner = "Couldn't render invoice PDF: \(EngineError(error).description)"
        }
    }

    // MARK: - Helpers

    public func accountBalance(_ code: String) -> String? {
        accounts.first(where: { $0.code == code })?.balance
    }

    public func callBooks<Result: Decodable & Sendable>(
        _ op: String,
        _ arguments: [String: JSONValue]
    ) async throws -> Result {
        let selection = selectionID
        do {
            let result = try await requests.call(op, arguments, as: Result.self)
            guard selection == selectionID else { throw CancellationError() }
            return result
        } catch {
            guard selection == selectionID else { throw CancellationError() }
            throw error
        }
    }

    private func decodeAccountList(_ raw: JSONValue) -> [BooksAccountRecord] {
        guard let data = try? JSONEncoder().encode(raw),
              let decoded = try? JSONDecoder().decode([BooksAccountRecord].self, from: data)
        else { return [] }
        return decoded
    }
}
