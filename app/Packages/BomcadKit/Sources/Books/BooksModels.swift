import Engine
import Foundation

// MARK: - JSON Extraction Helpers (Exact String Decimals, Zero Float Coercion)

extension JSONValue {
    public var object: [String: JSONValue]? {
        if case .object(let map) = self { return map }
        return nil
    }

    public func value(for keys: String...) -> JSONValue? {
        guard case .object(let map) = self else { return nil }
        for key in keys {
            if let v = map[key], v != .null { return v }
        }
        return nil
    }

    public var decimalString: String? {
        switch self {
        case .string(let s):
            let trimmed = s.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? nil : trimmed
        case .number(let n):
            if n.rounded() == n, abs(n) < 9_000_000_000_000 {
                return String(Int64(n))
            }
            return String(n)
        default:
            return nil
        }
    }

    public var intValue: Int? {
        switch self {
        case .number(let n): return Int(n)
        case .string(let s): return Int(s.trimmingCharacters(in: .whitespacesAndNewlines))
        default: return nil
        }
    }
}

// MARK: - Sign-Off & Accounting Basis

public enum BooksAccountingBasis: String, CaseIterable, Identifiable, Sendable {
    case accrual
    case cash

    public var id: String { rawValue }
    public var label: String { self == .accrual ? "Accrual" : "Bank Activity" }
}

public struct BooksActionSignOff: Sendable {
    public let confirmed: Bool
    public let actorId: String
    public let displayName: String
    public let role: String

    public init(confirmed: Bool = true, actorId: String, displayName: String? = nil, role: String = "admin") {
        self.confirmed = confirmed
        self.actorId = actorId
        self.displayName = displayName ?? actorId
        self.role = role
    }

    public var json: JSONValue {
        .object([
            "confirmed": .bool(confirmed),
            "actor_id": .string(actorId),
            "display_name": .string(displayName),
            "role": .string(role),
        ])
    }
}

// MARK: - Vault & Provider Boundaries (Exact Match to crates/books/src/{types,vault}.rs)

public struct BooksProviderBoundaries: Decodable, Hashable, Sendable {
    public let localLedgerSqlite: String
    public let statementImport: String
    public let liveBankFeeds: String
    public let onlinePaymentLinks: String
    public let receiptOcr: String
    public let usSalesTax: String
    public let payroll: String
    public let liveMoneyConnected: Bool

    enum CodingKeys: String, CodingKey {
        case localLedgerSqlite = "local_ledger_sqlite"
        case statementImport = "statement_import"
        case liveBankFeeds = "live_bank_feeds"
        case onlinePaymentLinks = "online_payment_links"
        case receiptOcr = "receipt_ocr"
        case usSalesTax = "us_sales_tax"
        case payroll
        case liveMoneyConnected = "live_money_connected"
    }
}

public struct BooksCompanyMeta: Decodable, Hashable, Sendable {
    public let vaultVersion: Int
    public let vaultId: String
    public let companyCode: String
    public let legalName: String
    public let currency: String
    public let fiscalYearStartMonth: Int
    public let isPrivate: Bool
    public let createdAt: String
    public let linkedCadProject: String?
    public let taxId: String?
    public let street: String?
    public let city: String?
    public let state: String?
    public let postalCode: String?
    public let countryIso2: String

    enum CodingKeys: String, CodingKey {
        case vaultVersion = "vault_version"
        case vaultId = "vault_id"
        case companyCode = "company_code"
        case legalName = "legal_name"
        case currency
        case fiscalYearStartMonth = "fiscal_year_start_month"
        case isPrivate = "is_private"
        case createdAt = "created_at"
        case linkedCadProject = "linked_cad_project"
        case taxId = "tax_id"
        case street, city, state
        case postalCode = "postal_code"
        case countryIso2 = "country_iso2"
    }
}

public struct BooksVaultSummary: Decodable, Hashable, Sendable {
    public let vaultPath: String
    public let sqlitePath: String
    public let attachmentsDir: String
    public let meta: BooksCompanyMeta
    public let durable: Bool
    public let isolatedPerCustomerSqlite: Bool
    public let eventCount: Int
    public let attachmentCount: Int
    public let latestSeq: Int
    public let providerBoundaries: BooksProviderBoundaries

    enum CodingKeys: String, CodingKey {
        case vaultPath = "vault_path"
        case sqlitePath = "sqlite_path"
        case attachmentsDir = "attachments_dir"
        case meta, durable
        case isolatedPerCustomerSqlite = "isolated_per_customer_sqlite"
        case eventCount = "event_count"
        case attachmentCount = "attachment_count"
        case latestSeq = "latest_seq"
        case providerBoundaries = "provider_boundaries"
    }
}

public struct BooksEvidencePointer: Decodable, Hashable, Identifiable, Sendable {
    public let kind: String
    public let refId: String
    public let label: String
    public let attachmentId: String?
    public let journalEntryId: String?
    public let partId: String?
    public let lotId: String?
    public let serialNo: String?
    public let date: String?

    public var id: String { "\(kind):\(refId):\(attachmentId ?? "")" }

    enum CodingKeys: String, CodingKey {
        case kind
        case refId = "id"
        case label
        case attachmentId = "attachment_id"
        case journalEntryId = "journal_entry_id"
        case partId = "part_id"
        case lotId = "lot_id"
        case serialNo = "serial_no"
        case date
    }
}

public struct BooksAccountRecord: Decodable, Hashable, Identifiable, Sendable {
    public let code: String
    public let name: String
    public let accountType: String
    public let role: String
    public let active: Bool
    public let isSystem: Bool
    public let taxLineHint: String?
    public let balance: String

    public var id: String { code }

    enum CodingKeys: String, CodingKey {
        case code, name, role, active, balance
        case accountType = "account_type"
        case isSystem = "is_system"
        case taxLineHint = "tax_line_hint"
    }
}

public struct BooksVaultBackupManifest: Decodable, Hashable, Sendable {
    public let formatVersion: Int
    public let exportedAt: String
    public let vaultId: String
    public let companyCode: String
    public let legalName: String
    public let eventCount: Int
    public let filesSha256: [String: String]

    enum CodingKeys: String, CodingKey {
        case formatVersion = "format_version"
        case exportedAt = "exported_at"
        case vaultId = "vault_id"
        case companyCode = "company_code"
        case legalName = "legal_name"
        case eventCount = "event_count"
        case filesSha256 = "files_sha256"
    }
}

public struct BooksExportVaultReport: Decodable, Hashable, Sendable {
    public let archivePath: String
    public let archiveSha256: String
    public let archiveBytes: Int
    public let manifest: BooksVaultBackupManifest

    enum CodingKeys: String, CodingKey {
        case archivePath = "archive_path"
        case archiveSha256 = "archive_sha256"
        case archiveBytes = "archive_bytes"
        case manifest
    }
}

public struct BooksRestoreVaultReport: Decodable, Hashable, Sendable {
    public let restoredVaultPath: String
    public let manifest: BooksVaultBackupManifest
    public let verifiedFileCount: Int
    public let verifiedEventCount: Int
    public let trialBalanceBalanced: Bool
    public let trialBalanceDebits: String
    public let trialBalanceCredits: String

    enum CodingKeys: String, CodingKey {
        case restoredVaultPath = "restored_vault_path"
        case manifest
        case verifiedFileCount = "verified_file_count"
        case verifiedEventCount = "verified_event_count"
        case trialBalanceBalanced = "trial_balance_balanced"
        case trialBalanceDebits = "trial_balance_debits"
        case trialBalanceCredits = "trial_balance_credits"
    }
}

// MARK: - Operational Row View Models (Exact Match to crates/books/src/*.rs)

public struct BooksVendorBillRow: Identifiable, Hashable, Sendable {
    public let id: String
    public let internalBillId: String
    public let billId: String
    public let vendorId: String
    public let vendor: String
    public let date: String
    public let dueDate: String?
    public let total: String
    public let openAmount: String
    public let status: String
    public let printedReference: String?
    public let receiptId: String?
    public let offsetAccount: String?
    public let journalEntryId: String?
    public let attachmentId: String?

    public static func from(_ value: JSONValue, index: Int) -> BooksVendorBillRow {
        let billId = value.value(for: "bill_id")?.string ?? "BILL-\(index + 1)"
        let internalId = value.value(for: "internal_bill_id")?.string ?? billId
        return BooksVendorBillRow(
            id: "\(internalId)#\(index)",
            internalBillId: internalId,
            billId: billId,
            vendorId: value.value(for: "vendor_id")?.string ?? "",
            vendor: value.value(for: "vendor_name", "vendor_id")?.string ?? "—",
            date: value.value(for: "date")?.string ?? "—",
            dueDate: value.value(for: "due_date")?.string,
            total: value.value(for: "amount")?.decimalString ?? "0.00",
            openAmount: value.value(for: "open_amount")?.decimalString ?? "0.00",
            status: value.value(for: "status")?.string ?? "open",
            printedReference: value.value(for: "printed_reference")?.string,
            receiptId: value.value(for: "receipt_id")?.string,
            offsetAccount: value.value(for: "offset_account")?.string,
            journalEntryId: value.value(for: "journal_entry_id")?.string,
            attachmentId: value.value(for: "attachment_id")?.string
        )
    }
}

public struct BooksCustomerInvoiceRow: Identifiable, Hashable, Sendable {
    public let id: String
    public let invoiceId: String
    public let customerId: String
    public let customer: String
    public let date: String
    public let dueDate: String?
    public let subtotal: String
    public let tax: String
    public let total: String
    public let openAmount: String
    public let status: String
    public let shipmentId: String?
    public let taxNote: String?
    public let paymentLinkUrl: String?
    public let journalEntryId: String?

    public static func from(_ value: JSONValue, index: Int) -> BooksCustomerInvoiceRow {
        let invId = value.value(for: "invoice_id")?.string ?? "INV-\(index + 1)"
        return BooksCustomerInvoiceRow(
            id: "\(invId)#\(index)",
            invoiceId: invId,
            customerId: value.value(for: "customer_id")?.string ?? "",
            customer: value.value(for: "customer_name", "customer_id")?.string ?? "—",
            date: value.value(for: "date")?.string ?? "—",
            dueDate: value.value(for: "due_date")?.string,
            subtotal: value.value(for: "subtotal")?.decimalString ?? "0.00",
            tax: value.value(for: "tax_amount")?.decimalString ?? "0.00",
            total: value.value(for: "grand_total", "total_amount", "total")?.decimalString ?? "0.00",
            openAmount: value.value(for: "open_amount")?.decimalString ?? "0.00",
            status: value.value(for: "status")?.string ?? "open",
            shipmentId: value.value(for: "shipment_id")?.string,
            taxNote: value.value(for: "tax_note")?.string,
            paymentLinkUrl: value.value(for: "payment_link_url")?.string,
            journalEntryId: value.value(for: "journal_entry_id")?.string
        )
    }
}

public struct BooksBuildMarginRow: Identifiable, Hashable, Sendable {
    public let id: String
    public let workOrderId: String
    public let date: String?
    public let componentPart: String
    public let componentLot: String
    public let finishedPart: String
    public let revision: String
    public let unitsBuilt: String
    public let serials: [String]
    public let actualUnitCost: String
    public let totalMaterialCost: String?
    public let unitsShipped: String
    public let actualCogs: String
    public let invoicedRevenue: String
    public let grossProfit: String
    public let grossMarginPct: String?
    public let invoiceIds: [String]
    public let shipmentIds: [String]

    public static func fromTrace(_ value: JSONValue, date: String?, totalMaterialCost: String?, index: Int) -> BooksBuildMarginRow {
        let wo = value.value(for: "work_order_id")?.string ?? "WO-\(index + 1)"
        return BooksBuildMarginRow(
            id: "\(wo)#\(index)",
            workOrderId: wo,
            date: date,
            componentPart: value.value(for: "component_part")?.string ?? "—",
            componentLot: value.value(for: "component_lot")?.string ?? "—",
            finishedPart: value.value(for: "finished_part")?.string ?? "—",
            revision: value.value(for: "revision")?.string ?? "—",
            unitsBuilt: value.value(for: "units_built")?.decimalString ?? "0",
            serials: value.value(for: "serials")?.array?.compactMap(\.string) ?? [],
            actualUnitCost: value.value(for: "actual_unit_cost")?.decimalString ?? "0.00",
            totalMaterialCost: totalMaterialCost,
            unitsShipped: value.value(for: "units_shipped")?.decimalString ?? "0",
            actualCogs: value.value(for: "actual_cogs")?.decimalString ?? "0.00",
            invoicedRevenue: value.value(for: "invoiced_revenue")?.decimalString ?? "0.00",
            grossProfit: value.value(for: "gross_profit")?.decimalString ?? "0.00",
            grossMarginPct: value.value(for: "gross_margin_pct")?.string,
            invoiceIds: value.value(for: "invoice_ids")?.array?.compactMap(\.string) ?? [],
            shipmentIds: value.value(for: "shipment_ids")?.array?.compactMap(\.string) ?? []
        )
    }

    public static func fromBuild(_ value: JSONValue, index: Int) -> BooksBuildMarginRow {
        let wo = value.value(for: "work_order_id")?.string ?? "WO-\(index + 1)"
        return BooksBuildMarginRow(
            id: "\(wo)#\(index)",
            workOrderId: wo,
            date: value.value(for: "date")?.string,
            componentPart: value.value(for: "component_part")?.string ?? "—",
            componentLot: value.value(for: "component_lot")?.string ?? "—",
            finishedPart: value.value(for: "finished_part")?.string ?? "—",
            revision: value.value(for: "revision")?.string ?? "—",
            unitsBuilt: value.value(for: "units_built")?.decimalString ?? "0",
            serials: value.value(for: "serials")?.array?.compactMap(\.string) ?? [],
            actualUnitCost: value.value(for: "actual_unit_cost")?.decimalString ?? "0.00",
            totalMaterialCost: value.value(for: "total_material_cost")?.decimalString,
            unitsShipped: "0",
            actualCogs: "0.00",
            invoicedRevenue: "0.00",
            grossProfit: "0.00",
            grossMarginPct: nil,
            invoiceIds: [],
            shipmentIds: []
        )
    }
}

public struct BooksStockRow: Identifiable, Hashable, Sendable {
    public let id: String
    public let partId: String
    public let inventoryClass: String
    public let lotId: String?
    public let serialNo: String?
    public let onHand: String
    public let averageUnitCost: String?
    public let totalValue: String

    public static func from(_ value: JSONValue, index: Int) -> BooksStockRow {
        let part = value.value(for: "part_id")?.string ?? "PART-\(index + 1)"
        let lot = value.value(for: "lot_id")?.string
        let serial = value.value(for: "serial_no")?.string
        return BooksStockRow(
            id: "\(part)|\(lot ?? "")|\(serial ?? "")#\(index)",
            partId: part,
            inventoryClass: value.value(for: "inventory_class")?.string ?? "raw",
            lotId: lot,
            serialNo: serial,
            onHand: value.value(for: "on_hand")?.decimalString ?? "0",
            averageUnitCost: value.value(for: "average_unit_cost")?.decimalString,
            totalValue: value.value(for: "total_value")?.decimalString ?? "0.00"
        )
    }
}

public struct BooksStatementLineRow: Identifiable, Hashable, Sendable {
    public let id: String
    public let lineId: String
    public let accountCode: String
    public let date: String
    public let description: String
    public let amount: String
    public let status: String
    public let matchedJournalId: String?
    public let suggestedJournalId: String?
    public let suggestedReason: String?
    public let pending: Bool
    public let removed: Bool
    public let attachmentId: String?
    public let externalId: String?

    public static func from(_ value: JSONValue, index: Int) -> BooksStatementLineRow {
        let lineId = value.value(for: "line_id")?.string ?? "LINE-\(index + 1)"
        let matched = value.value(for: "matched_journal_id")?.string
        let status = value.value(for: "status")?.string ?? (matched != nil ? "matched" : "unmatched")
        let suggestion = value.value(for: "suggested_matches")?.array?.first
        return BooksStatementLineRow(
            id: "\(lineId)#\(index)",
            lineId: lineId,
            accountCode: value.value(for: "account_code")?.string ?? "1100",
            date: value.value(for: "date")?.string ?? "—",
            description: value.value(for: "description")?.string ?? "—",
            amount: value.value(for: "amount")?.decimalString ?? "0.00",
            status: status,
            matchedJournalId: matched,
            suggestedJournalId: suggestion?.value(for: "journal_entry_id")?.string,
            suggestedReason: suggestion?.value(for: "reason", "memo")?.string,
            pending: value.value(for: "pending")?.bool ?? false,
            removed: value.value(for: "removed")?.bool ?? false,
            attachmentId: value.value(for: "source_attachment_id", "attachment_id")?.string,
            externalId: value.value(for: "external_id")?.string
        )
    }
}

public struct BooksReceiptRow: Identifiable, Hashable, Sendable {
    public let id: String
    public let receiptId: String
    public let filename: String
    public let mimeType: String
    public let status: String
    public let vendorHint: String?
    public let dateHint: String?
    public let totalHint: String?
    public let suggestedCategory: String?
    public let suggestedReason: String?
    public let attachmentId: String
    public let duplicateOfReceiptId: String?
    public let linkedJournalId: String?
    public let candidateStatementLineIds: [String]

    public static func from(_ value: JSONValue, index: Int) -> BooksReceiptRow {
        let rid = value.value(for: "receipt_id")?.string ?? "RCPT-\(index + 1)"
        let ext = value.value(for: "extracted")
        return BooksReceiptRow(
            id: "\(rid)#\(index)",
            receiptId: rid,
            filename: value.value(for: "filename")?.string ?? "receipt",
            mimeType: value.value(for: "mime_type")?.string ?? "text/plain",
            status: value.value(for: "status")?.string ?? "needs_review",
            vendorHint: ext?.value(for: "vendor")?.string,
            dateHint: ext?.value(for: "date")?.string,
            totalHint: ext?.value(for: "total")?.decimalString,
            suggestedCategory: ext?.value(for: "suggested_category")?.string,
            suggestedReason: ext?.value(for: "suggested_category_reason")?.string,
            attachmentId: value.value(for: "attachment_id")?.string ?? "",
            duplicateOfReceiptId: value.value(for: "duplicate_of_receipt_id")?.string,
            linkedJournalId: value.value(for: "linked_journal_id")?.string,
            candidateStatementLineIds: ext?.value(for: "candidate_statement_line_ids")?.array?.compactMap(\.string) ?? []
        )
    }
}

public struct BooksOutstandingBookItem: Identifiable, Hashable, Sendable {
    public let id: String
    public let journalEntryId: String
    public let postingDate: String
    public let reference: String
    public let memo: String
    public let signedImpact: String

    public static func from(_ value: JSONValue, index: Int) -> BooksOutstandingBookItem {
        let je = value.value(for: "journal_entry_id")?.string ?? "JE-\(index + 1)"
        return BooksOutstandingBookItem(
            id: "\(je)#\(index)",
            journalEntryId: je,
            postingDate: value.value(for: "posting_date")?.string ?? "—",
            reference: value.value(for: "reference")?.string ?? "",
            memo: value.value(for: "memo")?.string ?? "",
            signedImpact: value.value(for: "signed_impact")?.decimalString ?? "0.00"
        )
    }
}

public struct BooksReconciliationView: Hashable, Sendable {
    public let accountCode: String
    public let accountName: String
    public let cutoffDate: String
    public let statementOpening: String
    public let statementClosing: String
    public let booksBalance: String
    public let clearedBalance: String
    public let booksMinusStatement: String
    public let reconciliationDifference: String
    public let unmatchedCount: Int
    public let outstandingItems: [BooksOutstandingBookItem]
    public let modifiedClearedWarnings: [String]
    public let isReconciled: Bool
    public let status: String
    public let closedReconciliationId: String?

    public var outstandingCount: Int { outstandingItems.count }

    public var isMissingStatement: Bool {
        status.lowercased().contains("missing")
    }

    public var isLocked: Bool {
        closedReconciliationId != nil && isReconciled
    }

    public var canComplete: Bool {
        !isLocked && !isMissingStatement && isReconciled && BooksDecimal.isZero(reconciliationDifference) && unmatchedCount == 0
    }

    public static func from(_ value: JSONValue) -> BooksReconciliationView {
        let booksMinus = value.value(for: "books_minus_statement")?.decimalString ?? "0.00"
        let recDiff = value.value(for: "reconciliation_difference")?.decimalString ?? booksMinus
        let unmatchedLines = value.value(for: "unmatched_statement_lines")?.array ?? []
        let outstandingRaw = value.value(for: "outstanding_book_items")?.array ?? []
        let outstanding = outstandingRaw.enumerated().map { BooksOutstandingBookItem.from($0.element, index: $0.offset) }
        let warnings = value.value(for: "modified_cleared_warnings")?.array?.compactMap(\.string) ?? []
        let isRec = value.value(for: "is_reconciled")?.bool ?? false
        return BooksReconciliationView(
            accountCode: value.value(for: "account_code")?.string ?? "1100",
            accountName: value.value(for: "account_name")?.string ?? "Checking",
            cutoffDate: value.value(for: "cutoff_date")?.string ?? "—",
            statementOpening: value.value(for: "statement_opening")?.decimalString ?? "0.00",
            statementClosing: value.value(for: "statement_closing")?.decimalString ?? "0.00",
            booksBalance: value.value(for: "books_balance")?.decimalString ?? "0.00",
            clearedBalance: value.value(for: "cleared_balance")?.decimalString ?? "0.00",
            booksMinusStatement: booksMinus,
            reconciliationDifference: recDiff,
            unmatchedCount: unmatchedLines.count,
            outstandingItems: outstanding,
            modifiedClearedWarnings: warnings,
            isReconciled: isRec,
            status: value.value(for: "status")?.string ?? (isRec ? "reconciled" : "unreconciled"),
            closedReconciliationId: value.value(for: "closed_reconciliation_id")?.string
        )
    }
}

public struct BooksFutureQuoteView: Identifiable, Hashable, Sendable {
    public let id: String
    public let proposalId: String
    public let date: String
    public let baselineWorkOrderId: String
    public let baselineRevision: String
    public let proposedRevision: String
    public let proposedPartId: String
    public let plannedUnits: String
    public let baselineActualUnitCost: String
    public let proposedUnitPrice: String
    public let baselineCostForPlannedUnits: String
    public let proposedCostForPlannedUnits: String
    public let possibleSavings: String
    public let historicalClosedGrossProfit: String
    public let historicalClosedNetIncome: String
    public let changeToHistoricalProfit: String
    public let existingStockValueUnchanged: String
    public let physicalFitStatus: String
    public let uncertainties: [String]
    public let postedToLedger: Bool

    public static func from(_ value: JSONValue) -> BooksFutureQuoteView {
        let pid = value.value(for: "proposal_id")?.string ?? "QUOTE"
        return BooksFutureQuoteView(
            id: pid,
            proposalId: pid,
            date: value.value(for: "date")?.string ?? "—",
            baselineWorkOrderId: value.value(for: "baseline_work_order_id")?.string ?? "—",
            baselineRevision: value.value(for: "baseline_revision")?.string ?? "—",
            proposedRevision: value.value(for: "proposed_revision")?.string ?? "—",
            proposedPartId: value.value(for: "proposed_part_id")?.string ?? "—",
            plannedUnits: value.value(for: "planned_units")?.decimalString ?? "0",
            baselineActualUnitCost: value.value(for: "baseline_actual_unit_cost")?.decimalString ?? "0.00",
            proposedUnitPrice: value.value(for: "proposed_unit_price")?.decimalString ?? "0.00",
            baselineCostForPlannedUnits: value.value(for: "baseline_cost_for_planned_units")?.decimalString ?? "0.00",
            proposedCostForPlannedUnits: value.value(for: "proposed_cost_for_planned_units")?.decimalString ?? "0.00",
            possibleSavings: value.value(for: "possible_savings")?.decimalString ?? "0.00",
            historicalClosedGrossProfit: value.value(for: "historical_closed_gross_profit")?.decimalString ?? "0.00",
            historicalClosedNetIncome: value.value(for: "historical_closed_net_income")?.decimalString ?? "0.00",
            changeToHistoricalProfit: value.value(for: "change_to_historical_profit")?.decimalString ?? "0.00",
            existingStockValueUnchanged: value.value(for: "existing_stock_value_unchanged")?.decimalString ?? "0.00",
            physicalFitStatus: value.value(for: "physical_fit_status")?.string ?? "unverified",
            uncertainties: value.value(for: "uncertainties")?.array?.compactMap(\.string) ?? [],
            postedToLedger: value.value(for: "posted_to_ledger")?.bool ?? false
        )
    }
}

public struct BooksBoundedTaxQuoteView: Hashable, Sendable {
    public let supported: Bool
    public let jurisdiction: String
    public let rateSource: String
    public let filingStatus: String
    public let subtotal: String
    public let taxTotal: String
    public let grandTotal: String
    public let exemptOrUnsupportedReason: String?

    public static func from(_ value: JSONValue) -> BooksBoundedTaxQuoteView {
        BooksBoundedTaxQuoteView(
            supported: value.value(for: "supported")?.bool ?? false,
            jurisdiction: value.value(for: "jurisdiction")?.string ?? "—",
            rateSource: value.value(for: "rate_source")?.string ?? "—",
            filingStatus: value.value(for: "filing_status")?.string ?? "—",
            subtotal: value.value(for: "subtotal")?.decimalString ?? "0.00",
            taxTotal: value.value(for: "tax_total")?.decimalString ?? "0.00",
            grandTotal: value.value(for: "grand_total")?.decimalString ?? "0.00",
            exemptOrUnsupportedReason: value.value(for: "exempt_or_unsupported_reason")?.string
        )
    }
}
