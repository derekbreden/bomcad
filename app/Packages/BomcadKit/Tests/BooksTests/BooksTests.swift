import Books
import Design
import Engine
import Foundation
import Testing

@Suite("Books Formatting, Safety & Live End-to-End Engine")
struct BooksTests {
    @Test("Exact decimal money formatting without IEEE-754 float coercion")
    func exactMoneyFormatting() {
        #expect(BooksDecimal.formatMoney("1325.00", currency: "USD") == "$1,325.00")
        #expect(BooksDecimal.formatMoney("-5.00", currency: "USD") == "−$5.00")
        #expect(BooksDecimal.formatMoney("-0.00", currency: "USD") == "$0.00")
        #expect(BooksDecimal.formatMoney("99999999999999.99", currency: "USD") == "$99,999,999,999,999.99")
        #expect(BooksDecimal.formatMoney("100.5", currency: "EUR") == "€100.50")
        #expect(BooksDecimal.isZero("0.00"))
        #expect(BooksDecimal.isZero("-0.00"))
        #expect(!BooksDecimal.isZero("0.01"))
        #expect(BooksDecimal.centsToDecimalString(132_500) == "1325.00")
        #expect(BooksDecimal.centsToDecimalString(-500) == "-5.00")
    }

    @Test("Danger-first word-bounded status badge classification never turns failures green")
    func statusBadgeClassification() {
        // Explicit regression checks from C6-02 / C6-08
        #expect(BooksStatusTone.classify("invalid") == .danger)
        #expect(BooksStatusTone.classify("INVALID") == .danger)
        #expect(BooksStatusTone.classify("unbalanced") == .danger)
        #expect(BooksStatusTone.classify("Trial Balance Unbalanced") == .danger)
        #expect(BooksStatusTone.classify("unreconciled") == .danger)
        #expect(BooksStatusTone.classify("decommissioned") == .danger)
        #expect(BooksStatusTone.classify("overdue") == .danger)
        #expect(BooksStatusTone.classify("unmatched") == .warning)
        #expect(BooksStatusTone.classify("missing_statement") == .warning)
        #expect(BooksStatusTone.classify("modified_cleared_item") == .danger)
        #expect(BooksAccountingBasis.cash.label == "Bank Activity")
        #expect(BooksStatusTone.classify("needs_review") == .warning)
        #expect(BooksStatusTone.classify("reopened") == .warning)
        #expect(BooksStatusTone.classify("valid") == .pass)
        #expect(BooksStatusTone.classify("balanced") == .pass)
        #expect(BooksStatusTone.classify("reconciled") == .pass)
        #expect(BooksStatusTone.classify("matched") == .pass)
        #expect(BooksStatusTone.classify("paid") == .pass)
        #expect(BooksStatusTone.classify("closed") == .pass)
    }

    @Test("Git repository detector warns when private vault path is inside a Git checkout")
    @MainActor
    func gitDirectoryWarning() throws {
        let tmp = FileManager.default.temporaryDirectory.appending(path: "books-git-check-\(UUID().uuidString)", directoryHint: .isDirectory)
        let repo = tmp.appending(path: "public-repo", directoryHint: .isDirectory)
        let nested = repo.appending(path: "sub/vault", directoryHint: .isDirectory)
        let outside = tmp.appending(path: "private-vault", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: repo.appending(path: ".git", directoryHint: .isDirectory), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: nested, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: outside, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmp) }

        #expect(BooksVaultRegistry.isInsideGitRepository(nested.path(percentEncoded: false)) == true)
        #expect(BooksVaultRegistry.isInsideGitRepository(outside.path(percentEncoded: false)) == false)
    }

    @Test("Live BooksModel runs complete June Pump Shop workflow, backup/restore, and isolated R2 quote via Engine FFI")
    @MainActor
    func liveJunePumpShopEndToEnd() async throws {
        let tmp = FileManager.default.temporaryDirectory.appending(path: "books-live-\(UUID().uuidString)", directoryHint: .isDirectory)
        let cache = tmp.appending(path: "cache", directoryHint: .isDirectory)
        let vaultURL = tmp.appending(path: "pump-vault", directoryHint: .isDirectory)
        let backupURL = tmp.appending(path: "pump-backup.tar.gz")
        let restoredURL = tmp.appending(path: "pump-restored", directoryHint: .isDirectory)
        let cpaURL = tmp.appending(path: "pump-cpa", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: cache, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmp) }

        let suiteName = "com.bomcad.test.books.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let engine = try Engine(cacheDirectory: cache, appVersion: "test")
        let registry = BooksVaultRegistry(defaults: defaults)
        let model = BooksModel(projectRoot: tmp.path(percentEncoded: false), requests: .engine(engine), registry: registry, defaults: defaults)
        model.asOfDate = "2026-06-30"

        // 1. Create blank private vault
        try await model.createBlankVault(at: vaultURL, companyCode: "PUMP1", legalName: "Fictional June Pump Shop LLC")
        #expect(model.vaultSummary?.value?.meta.companyCode == "PUMP1")
        #expect(model.vaultSummary?.value?.providerBoundaries.liveMoneyConnected == false)

        // 2. Opening equity + custom account create/rename/deactivate
        _ = try await model.performSignedOp(
            "books.opening.record",
            arguments: [
                "entry_id": .string("OPEN1"),
                "date": .string("2026-06-01"),
                "memo": .string("Opening owner capital"),
                "lines": .array([
                    .object(["account": .string("1100"), "amount": .string("1000.00"), "side": .string("debit")]),
                    .object(["account": .string("3000"), "amount": .string("1000.00"), "side": .string("credit")]),
                ]),
            ],
            actor: "Owner",
            successMessage: "Opening recorded"
        )
        _ = try await model.performSignedOp(
            "books.accounts.create",
            arguments: ["code": .string("6380"), "name": .string("Bench Jigs"), "account_type": .string("expense"), "role": .string("expense")],
            actor: "Owner",
            successMessage: "Account created"
        )
        _ = try await model.performSignedOp(
            "books.accounts.rename",
            arguments: ["code": .string("6380"), "new_name": .string("Assembly Fixtures")],
            actor: "Owner",
            successMessage: "Account renamed"
        )
        #expect(model.accounts.first(where: { $0.code == "6380" })?.name == "Assembly Fixtures")

        // 3. PO -> Receive LOT1 -> Bill -> Card Pay -> Checking Transfer
        _ = try await model.performSignedOp(
            "books.po.create",
            arguments: [
                "po_id": .string("PO1"), "date": .string("2026-06-02"), "vendor_id": .string("V-1"),
                "vendor_name": .string("Fictional Pump Supply"), "part_id": .string("PUMP-A"),
                "quantity": .string("12"), "unit_price": .string("25.00"),
            ],
            actor: "Owner",
            successMessage: "PO created"
        )
        _ = try await model.performSignedOp(
            "books.po.receive",
            arguments: [
                "receipt_id": .string("REC1"), "po_id": .string("PO1"), "date": .string("2026-06-04"),
                "lot_id": .string("LOT1"), "quantity": .string("12"),
            ],
            actor: "Owner",
            successMessage: "PO received"
        )
        _ = try await model.performSignedOp(
            "books.bills.record",
            arguments: [
                "bill_id": .string("BILL1"), "date": .string("2026-06-05"), "vendor_id": .string("V-1"),
                "vendor_name": .string("Fictional Pump Supply"), "receipt_id": .string("REC1"), "amount": .string("300.00"),
            ],
            actor: "Owner",
            successMessage: "Bill posted"
        )
        _ = try await model.performSignedOp(
            "books.bills.pay",
            arguments: [
                "payment_id": .string("CP1"), "bill_id": .string("BILL1"), "date": .string("2026-06-06"),
                "amount": .string("300.00"), "pay_from_account": .string("2050"),
            ],
            actor: "Owner",
            successMessage: "Bill paid by card"
        )
        _ = try await model.performSignedOp(
            "books.transfer.record",
            arguments: [
                "transfer_id": .string("CARDPAY1"), "date": .string("2026-06-15"),
                "from_account": .string("1100"), "to_account": .string("2050"), "amount": .string("300.00"),
            ],
            actor: "Owner",
            successMessage: "Card paid from checking"
        )

        // 4. Serialized build -> Ship -> Invoice -> PDF Evidence -> Collect -> Processor Payout
        _ = try await model.performSignedOp(
            "books.builds.record",
            arguments: [
                "work_order_id": .string("WO1"), "date": .string("2026-06-08"),
                "component_part": .string("PUMP-A"), "component_lot": .string("LOT1"),
                "finished_part": .string("PUMP-A-FG"), "revision": .string("R1"), "units": .string("8"),
                "serials": .array(["M01", "M02", "M03", "M04", "M05", "M06", "M07", "M08"].map(JSONValue.string)),
            ],
            actor: "Owner",
            successMessage: "Build recorded"
        )
        _ = try await model.performSignedOp(
            "books.shipments.record",
            arguments: ["shipment_id": .string("SHIP1"), "work_order_id": .string("WO1"), "date": .string("2026-06-10"), "units": .string("8")],
            actor: "Owner",
            successMessage: "Shipment recorded"
        )
        _ = try await model.performSignedOp(
            "books.invoices.create",
            arguments: [
                "invoice_id": .string("INV1"), "date": .string("2026-06-10"),
                "customer_id": .string("C-1"), "customer_name": .string("Fictional Buyer"),
                "shipment_id": .string("SHIP1"),
                "lines": .array([
                    .object([
                        "part_id": .string("PUMP-A-FG"), "description": .string("Pump Assembly R1"),
                        "quantity": .string("8"), "unit_price": .string("75.00"), "is_service": .bool(false),
                    ])
                ]),
                "tax_amount": .string("48.00"), "tax_note": .string("Illustrative example tax"),
            ],
            actor: "Owner",
            successMessage: "Invoice created"
        )
        // Evidence never auto-opens; opens only when owner clicks View PDF
        #expect(model.presentedEvidence == nil)
        await model.openInvoicePDFEvidence(invoiceId: "INV1")
        #expect(model.presentedEvidence?.isPDF == true)
        #expect((model.presentedEvidence?.data.count ?? 0) > 500)
        model.presentedEvidence = nil

        _ = try await model.performSignedOp(
            "books.payments.collect",
            arguments: [
                "payment_id": .string("PAY1"), "invoice_id": .string("INV1"), "date": .string("2026-06-12"),
                "amount": .string("648.00"), "deposit_account": .string("1150"),
            ],
            actor: "Owner",
            successMessage: "Payment collected"
        )
        _ = try await model.performSignedOp(
            "books.payments.payout",
            arguments: [
                "payout_id": .string("DEP1"), "date": .string("2026-06-14"),
                "gross_collected": .string("648.00"), "fee_amount": .string("18.00"), "net_deposit": .string("630.00"),
            ],
            actor: "Owner",
            successMessage: "Payout settled"
        )

        // 5. Double statement import idempotency + pre-fee $5 difference + record fee
        let csv = "date,id,description,amount\n2026-06-14,B1,Processor payout DEP1,630.00\n2026-06-15,B2,Card transfer CARDPAY1,-300.00\n2026-06-30,B3,Monthly bank fee,-5.00\n"
        let imp1 = try await model.performSignedOp(
            "books.statements.import",
            arguments: [
                "account_code": .string("1100"), "format": .string("csv"), "source_label": .string("june-bank.csv"),
                "opening_balance": .string("1000.00"), "closing_balance": .string("1325.00"), "period_end": .string("2026-06-30"),
                "raw_content": .string(csv),
            ],
            actor: "Owner",
            successMessage: "Imported statement"
        )
        #expect(imp1.value(for: "imported_count")?.intValue == 3)
        let imp2 = try await model.performSignedOp(
            "books.statements.import",
            arguments: [
                "account_code": .string("1100"), "format": .string("csv"), "source_label": .string("june-bank.csv"),
                "opening_balance": .string("1000.00"), "closing_balance": .string("1325.00"), "period_end": .string("2026-06-30"),
                "raw_content": .string(csv),
            ],
            actor: "Owner",
            successMessage: "Re-imported statement"
        )
        #expect(imp2.value(for: "imported_count")?.intValue == 0)
        #expect(imp2.value(for: "duplicate_skipped_count")?.intValue == 3)

        var feeLineId = ""
        for line in model.statementLines {
            if line.externalId == "B3" {
                feeLineId = line.lineId
            } else if let suggested = line.suggestedJournalId {
                _ = try await model.performSignedOp(
                    "books.statements.match",
                    arguments: ["line_id": .string(line.lineId), "journal_entry_id": .string(suggested)],
                    actor: "Owner",
                    successMessage: "Matched"
                )
            }
        }
        // Pre-fee check: $1,330 cash, $382 net income, +$5.00 bank difference
        #expect(BooksDecimal.parse(model.accountBalance("1100")) == Decimal(string: "1330.00"))
        #expect(BooksDecimal.parse(model.reconciliation?.booksMinusStatement) == Decimal(string: "5.00"))
        #expect(model.reconciliation?.canComplete == false)

        // Post & match missing $5 bank fee
        _ = try await model.performSignedOp(
            "books.statements.create_and_match",
            arguments: ["line_id": .string(feeLineId), "category_account": .string("6210"), "memo": .string("Monthly bank fee")],
            actor: "Owner",
            successMessage: "Fee recorded"
        )
        #expect(BooksDecimal.parse(model.accountBalance("1100")) == Decimal(string: "1325.00"))
        #expect(BooksDecimal.parse(model.stockGlTieOut) == Decimal(string: "100.00"))
        #expect(BooksDecimal.parse(model.accountBalance("2200")) == Decimal(string: "48.00"))
        #expect(BooksDecimal.parse(model.financialStatements?.value(for: "income_statement")?.value(for: "gross_margin")?.decimalString) == Decimal(string: "400.00"))
        #expect(BooksDecimal.parse(model.financialStatements?.value(for: "income_statement")?.value(for: "net_income")?.decimalString) == Decimal(string: "377.00"))
        #expect(BooksDecimal.isZero(model.reconciliation?.booksMinusStatement))
        #expect(model.reconciliation?.canComplete == true)

        // Check actual part/lot/revision/sale/margin trace in UI model
        #expect(model.buildMargins.count == 1)
        #expect(model.buildMargins[0].componentPart == "PUMP-A")
        #expect(model.buildMargins[0].componentLot == "LOT1")
        #expect(model.buildMargins[0].revision == "R1")
        #expect(BooksDecimal.parse(model.buildMargins[0].grossProfit) == Decimal(string: "400.00"))

        // 6. Complete checking reconciliation, import & reconcile credit card (2050), then close June month
        _ = try await model.performSignedOp(
            "books.reconcile.complete",
            arguments: [
                "reconciliation_id": .string("REC-1100-2026-06"),
                "account_code": .string("1100"),
                "cutoff_date": .string("2026-06-30"),
                "statement_opening": .string("1000.00"),
                "statement_closing": .string("1325.00"),
            ],
            actor: "Owner",
            successMessage: "Reconciled checking"
        )
        #expect(model.reconciliation?.isLocked == true)

        // Import & reconcile 2050 Business Credit Card statement (required for clean month close)
        let cardCsv = "date,id,description,amount\n2026-06-06,C1,Supplier bill CP1,300.00\n2026-06-15,C2,Card payment CARDPAY1,-300.00\n"
        model.selectedReconcileAccount = "2050"
        _ = try await model.performSignedOp(
            "books.statements.import",
            arguments: [
                "account_code": .string("2050"), "format": .string("csv"), "source_label": .string("june-card.csv"),
                "opening_balance": .string("0.00"), "closing_balance": .string("0.00"), "period_end": .string("2026-06-30"),
                "raw_content": .string(cardCsv),
            ],
            actor: "Owner",
            successMessage: "Imported card statement"
        )
        for line in model.statementLines {
            if let suggested = line.suggestedJournalId {
                _ = try await model.performSignedOp(
                    "books.statements.match",
                    arguments: ["line_id": .string(line.lineId), "journal_entry_id": .string(suggested)],
                    actor: "Owner",
                    successMessage: "Matched card line"
                )
            }
        }
        #expect(model.reconciliation?.canComplete == true)
        _ = try await model.performSignedOp(
            "books.reconcile.complete",
            arguments: [
                "reconciliation_id": .string("REC-2050-2026-06"),
                "account_code": .string("2050"),
                "cutoff_date": .string("2026-06-30"),
                "statement_opening": .string("0.00"),
                "statement_closing": .string("0.00"),
            ],
            actor: "Owner",
            successMessage: "Reconciled card"
        )
        model.selectedReconcileAccount = "1100"
        await model.refreshReconciliationAndStatements()

        _ = try await model.performSignedOp(
            "books.period.close",
            arguments: ["year": .number(2026), "month": .number(6), "require_bank_reconciliation": .bool(true)],
            actor: "Owner",
            successMessage: "Month closed"
        )
        #expect(model.periodStatus == "closed")

        try await model.exportAccountantPackage(to: cpaURL)
        try await model.exportVaultBackup(to: backupURL)
        try await model.restoreVaultBackup(archiveURL: backupURL, to: restoredURL)
        #expect(model.lastRestoreReport?.trialBalanceBalanced == true)
        #expect(BooksDecimal.parse(model.accountBalance("1100")) == Decimal(string: "1325.00"))

        // Evaluate isolated $22 R2 quote on restored clean vault
        let quote = try await model.evaluateFutureQuote(
            proposalId: "PROP-R2",
            date: "2026-07-01",
            baselineWorkOrderId: "WO1",
            proposedRevision: "R2",
            proposedPartId: "PUMP-B",
            plannedUnits: "8",
            proposedUnitPrice: "22.00",
            physicalFitStatus: "unverified",
            notes: "Candidate R2 quote",
            actor: "Owner"
        )
        #expect(BooksDecimal.parse(quote.possibleSavings) == Decimal(string: "24.00"))
        #expect(BooksDecimal.isZero(quote.changeToHistoricalProfit))
        #expect(BooksDecimal.parse(quote.historicalClosedNetIncome) == Decimal(string: "377.00"))
        #expect(quote.postedToLedger == false)
        #expect(!quote.uncertainties.isEmpty)

        #expect(model.activityMonthEnds.contains("2026-06-30"))
        model.asOfDate = "2026-06-31"
        await model.refreshAll()
        #expect(model.errorBanner != nil)
        #expect(model.dashboard == nil)
        #expect(model.financialStatements == nil)
        #expect(model.buildMargins.isEmpty)
        model.asOfDate = "2026-06-30"
        await model.refreshAll()
        #expect(model.errorBanner == nil)
        #expect(BooksDecimal.parse(model.accountBalance("1100")) == Decimal(string: "1325.00"))
    }
}
