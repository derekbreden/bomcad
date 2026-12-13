import AppKit
import Design
import Engine
import SwiftUI

/// Owner Review & Overview tab: live KPIs, Review Alerts, Opening Balances,
/// Custom Accounts/Categories (create/rename/deactivate), Receipt Inbox (ingest + OCR + approve + view evidence),
/// and honest external provider boundaries.
struct BooksReviewTab: View {
    @Bindable var model: BooksModel
    @Environment(\.booksMetrics) private var metrics

    // Opening balance form (clean blank inputs — zero hardcoded case values)
    @State private var openingEntryId = ""
    @State private var openingDate = ""
    @State private var openingCash = ""
    @State private var openingMemo = ""

    // Custom account form
    @State private var newAcctCode = ""
    @State private var newAcctName = ""
    @State private var newAcctType = "expense"
    @State private var newAcctRole = "expense"

    // Inline account rename
    @State private var renamingCode: String? = nil
    @State private var renameDraft = ""

    // Inline receipt approval
    @State private var approvingReceiptId: String? = nil
    @State private var approveDate = ""
    @State private var approveVendor = ""
    @State private var approveAmount = ""
    @State private var approveCategory = "6320"
    @State private var approvePaidFrom = "2050"

    var body: some View {
        VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
            overviewKpiGrid

            if !model.reviewAlerts.isEmpty {
                reviewAlertsCard
            }

            ViewThatFits(in: .horizontal) {
                HStack(alignment: .top, spacing: metrics.sectionSpacing) {
                    openingAndAccountsColumn.frame(maxWidth: .infinity)
                    receiptsAndBoundariesColumn.frame(maxWidth: .infinity)
                }
                VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                    openingAndAccountsColumn
                    receiptsAndBoundariesColumn
                }
            }

            financialStatementsCard
            chartOfAccountsCard
        }
        .onAppear {
            if openingDate.isEmpty { openingDate = model.asOfDate }
            if approveDate.isEmpty { approveDate = model.asOfDate }
        }
    }

    private var overviewKpiGrid: some View {
        let stmts = model.financialStatements
        let checking = stmts?.value(for: "checking_balance")?.decimalString
            ?? model.accountBalance("1100")
            ?? "0.00"
        let stockVal = model.stockGlTieOut ?? {
            let raw = BooksDecimal.parse(model.accountBalance("1300")) ?? 0
            let wip = BooksDecimal.parse(model.accountBalance("1310")) ?? 0
            let fg = BooksDecimal.parse(model.accountBalance("1320")) ?? 0
            return "\(raw + wip + fg)"
        }()
        let taxPayable = stmts?.value(for: "tax_payable_balance")?.decimalString
            ?? model.accountBalance("2200")
            ?? "0.00"
        let pnl = stmts?.value(for: "income_statement")
        let grossProfit = pnl?.value(for: "gross_margin")?.decimalString ?? "0.00"
        let accrualNetIncome = pnl?.value(for: "net_income")?.decimalString ?? "0.00"
        let bankNetMovement = stmts?.value(for: "cash_basis_summary")?.value(for: "net_cash_income")?.decimalString
        let bankDiff = model.reconciliation?.booksMinusStatement

        return LazyVGrid(columns: [GridItem(.adaptive(minimum: 175), spacing: 12)], spacing: 12) {
            BooksKpiTile(label: "Checking Cash", value: BooksDecimal.formatMoney(checking, currency: model.currency), detail: "GL 1100")
            BooksKpiTile(label: "Stock on Hand", value: BooksDecimal.formatMoney(stockVal, currency: model.currency), detail: "Raw + WIP + FG")
            BooksKpiTile(label: "Sales Tax Payable", value: BooksDecimal.formatMoney(taxPayable, currency: model.currency), detail: "GL 2200 liability")
            BooksKpiTile(label: "Gross Profit", value: BooksDecimal.formatMoney(grossProfit, currency: model.currency), detail: "Sales minus COGS", tone: BooksDecimal.isPositive(grossProfit) ? .pass : .neutral)
            if model.basis == .cash, let bankNetMovement {
                BooksKpiTile(
                    label: "Net Cash Movement",
                    value: BooksDecimal.formatMoney(bankNetMovement, currency: model.currency),
                    detail: "Bank inflows − outflows (accrual profit: \(BooksDecimal.formatMoney(accrualNetIncome, currency: model.currency)))",
                    tone: BooksDecimal.isPositive(bankNetMovement) ? .pass : .neutral
                )
            } else {
                BooksKpiTile(
                    label: "Accrual Net Income",
                    value: BooksDecimal.formatMoney(accrualNetIncome, currency: model.currency),
                    detail: "Period through \(model.asOfDate)",
                    tone: BooksDecimal.isPositive(accrualNetIncome) ? .pass : .neutral
                )
            }
            if let bankDiff, let rec = model.reconciliation {
                let bankDetail: String = if rec.isMissingStatement {
                    "Statement not imported yet"
                } else if BooksDecimal.isZero(bankDiff) && rec.unmatchedCount == 0 && rec.outstandingCount == 0 {
                    "Statement matched"
                } else if rec.unmatchedCount > 0 {
                    "\(rec.unmatchedCount) unmatched line(s)"
                } else {
                    "\(rec.outstandingCount) outstanding book item(s)"
                }
                BooksKpiTile(
                    label: "Bank Difference",
                    value: BooksDecimal.formatMoney(bankDiff, currency: model.currency),
                    detail: bankDetail,
                    tone: (!rec.isMissingStatement && BooksDecimal.isZero(bankDiff) && rec.unmatchedCount == 0) ? .pass : .warning
                )
            }
        }
    }

    private var reviewAlertsCard: some View {
        BooksCard("Needs attention") {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(model.reviewAlerts.enumerated()), id: \.offset) { _, alert in
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .font(.caption)
                            .foregroundStyle(Palette.warning)
                            .padding(.top, 2)
                        Text(alert)
                            .font(metrics.bodyFont)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
        }
    }

    private var openingAndAccountsColumn: some View {
        VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
            BooksCard("Opening balance", subtitle: "Record the owner’s initial deposit in checking.") {
                VStack(alignment: .leading, spacing: 8) {
                    Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                        GridRow {
                            TextField("Entry ID", text: $openingEntryId, prompt: Text("OPEN1")).textFieldStyle(.roundedBorder)
                            TextField("Date", text: $openingDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder)
                            TextField("Opening Checking", text: $openingCash, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                        }
                    }
                    HStack {
                        TextField("Memo", text: $openingMemo, prompt: Text("Initial owner capital contribution")).textFieldStyle(.roundedBorder)
                        Button("Record Opening") {
                            let id = openingEntryId.trimmingCharacters(in: .whitespacesAndNewlines)
                            let cash = openingCash.trimmingCharacters(in: .whitespacesAndNewlines)
                            let dt = openingDate.trimmingCharacters(in: .whitespacesAndNewlines)
                            model.requestSignOff(
                                BooksSignOffRequest(
                                    title: "Record Opening Equity \(id)",
                                    summary: "Fund Checking (1100) with \(BooksDecimal.formatMoney(cash, currency: model.currency)) against Opening Equity (3000) on \(dt).",
                                    impactLines: [
                                        "DR 1100 Checking \(BooksDecimal.formatMoney(cash, currency: model.currency))",
                                        "CR 3000 Opening/Owner Equity \(BooksDecimal.formatMoney(cash, currency: model.currency))",
                                        "Zero P&L income or expense effect",
                                    ],
                                    confirmLabel: "Sign Off & Record Opening"
                                )
                            ) { actor, _ in
                                _ = try await model.performSignedOp(
                                    "books.opening.record",
                                    arguments: [
                                        "entry_id": .string(id),
                                        "date": .string(dt),
                                        "memo": .string(openingMemo.isEmpty ? "Opening balance" : openingMemo),
                                        "lines": .array([
                                            .object(["account": .string("1100"), "amount": .string(cash), "side": .string("debit")]),
                                            .object(["account": .string("3000"), "amount": .string(cash), "side": .string("credit")]),
                                        ]),
                                    ],
                                    actor: actor,
                                    successMessage: "Recorded opening balance entry \(id)."
                                )
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(Palette.enamel)
                        .disabled(openingEntryId.trimmingCharacters(in: .whitespaces).isEmpty || openingCash.trimmingCharacters(in: .whitespaces).isEmpty)
                    }
                }
            }

            BooksCard("Add an account", subtitle: "Create a new account or expense category.") {
                VStack(alignment: .leading, spacing: 8) {
                    Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                        GridRow {
                            TextField("Code", text: $newAcctCode, prompt: Text("6380")).textFieldStyle(.roundedBorder).frame(width: 84)
                            TextField("Account name", text: $newAcctName, prompt: Text("Prototyping Materials")).textFieldStyle(.roundedBorder)
                            Picker("", selection: $newAcctType) {
                                Text("Expense").tag("expense")
                                Text("Asset").tag("asset")
                                Text("Liability").tag("liability")
                                Text("Equity").tag("equity")
                                Text("Revenue").tag("revenue")
                            }
                            .labelsHidden()
                            .frame(width: 100)
                        }
                    }
                    HStack {
                        Picker("Role", selection: $newAcctRole) {
                            Text("Expense").tag("expense")
                            Text("Bank").tag("bank")
                            Text("Credit Card").tag("credit_card")
                            Text("Revenue").tag("revenue")
                            Text("Equity").tag("equity")
                        }
                        .frame(width: 180)
                        Spacer()
                        Button("Create Account") {
                            let code = newAcctCode.trimmingCharacters(in: .whitespacesAndNewlines)
                            let name = newAcctName.trimmingCharacters(in: .whitespacesAndNewlines)
                            model.requestSignOff(
                                BooksSignOffRequest(
                                    title: "Create Account \(code) \(name)",
                                    summary: "Add custom \(newAcctType) account (\(newAcctRole)) to this private vault.",
                                    confirmLabel: "Sign Off & Create"
                                )
                            ) { actor, _ in
                                _ = try await model.performSignedOp(
                                    "books.accounts.create",
                                    arguments: [
                                        "code": .string(code),
                                        "name": .string(name),
                                        "account_type": .string(newAcctType),
                                        "role": .string(newAcctRole),
                                    ],
                                    actor: actor,
                                    successMessage: "Added account \(code) \(name)."
                                )
                                newAcctCode = ""
                                newAcctName = ""
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(Palette.enamel)
                        .disabled(newAcctCode.trimmingCharacters(in: .whitespaces).isEmpty || newAcctName.trimmingCharacters(in: .whitespaces).isEmpty)
                    }
                }
            }
        }
    }

    private var receiptsAndBoundariesColumn: some View {
        VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
            BooksCard("Receipts", subtitle: "Review receipt details before posting an expense.") {
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        Button {
                            ingestReceiptFromDisk()
                        } label: {
                            Label("Attach Receipt File…", systemImage: "paperclip")
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(Palette.enamel)
                        Spacer()
                        Text("\(model.receipts.count) receipt(s)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }

                    if model.receipts.isEmpty {
                        Text("No receipts attached yet. Attach a PDF, image, or text receipt for local extraction and review.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(model.receipts) { rcpt in
                            VStack(alignment: .leading, spacing: 6) {
                                HStack(spacing: 10) {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(rcpt.filename).font(.callout.weight(.medium))
                                        Text([
                                            rcpt.vendorHint,
                                            rcpt.dateHint,
                                            rcpt.totalHint.map { BooksDecimal.formatMoney($0, currency: model.currency) },
                                            rcpt.suggestedCategory.map { "Suggested \($0)" },
                                        ].compactMap { $0 }.joined(separator: " · "))
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                    Spacer()
                                    if !rcpt.attachmentId.isEmpty {
                                        Button("View Evidence") {
                                            Task { await model.openAttachmentEvidence(attachmentId: rcpt.attachmentId, title: rcpt.filename) }
                                        }
                                        .buttonStyle(.bordered)
                                        .controlSize(.small)
                                    }
                                    if rcpt.status != "approved" {
                                        Button("Review & Post") {
                                            approvingReceiptId = (approvingReceiptId == rcpt.receiptId) ? nil : rcpt.receiptId
                                            approveDate = rcpt.dateHint ?? model.asOfDate
                                            approveVendor = rcpt.vendorHint ?? ""
                                            approveAmount = rcpt.totalHint ?? ""
                                            approveCategory = rcpt.suggestedCategory ?? "6320"
                                        }
                                        .buttonStyle(.borderedProminent)
                                        .tint(Palette.enamel)
                                        .controlSize(.small)
                                    }
                                    BooksStatusPill(rcpt.status)
                                }

                                if approvingReceiptId == rcpt.receiptId {
                                    HStack(spacing: 6) {
                                        TextField("Date", text: $approveDate).textFieldStyle(.roundedBorder).frame(width: 96)
                                        TextField("Vendor", text: $approveVendor, prompt: Text("Vendor")).textFieldStyle(.roundedBorder)
                                        TextField("Category", text: $approveCategory).textFieldStyle(.roundedBorder).frame(width: 72)
                                        TextField("Paid From", text: $approvePaidFrom).textFieldStyle(.roundedBorder).frame(width: 72)
                                        TextField("Amount", text: $approveAmount).textFieldStyle(.roundedBorder).frame(width: 82)
                                        Button("Approve") {
                                            model.requestSignOff(
                                                BooksSignOffRequest(
                                                    title: "Approve Receipt \(rcpt.filename)",
                                                    summary: "Post \(BooksDecimal.formatMoney(approveAmount, currency: model.currency)) to category \(approveCategory) paid from \(approvePaidFrom).",
                                                    confirmLabel: "Sign Off & Post Expense"
                                                )
                                            ) { actor, _ in
                                                _ = try await model.performSignedOp(
                                                    "books.receipts.approve",
                                                    arguments: [
                                                        "receipt_id": .string(rcpt.receiptId),
                                                        "date": .string(approveDate),
                                                        "vendor": .string(approveVendor),
                                                        "paid_from_account": .string(approvePaidFrom),
                                                        "splits": .array([
                                                            .object([
                                                                "category_account": .string(approveCategory),
                                                                "amount": .string(approveAmount),
                                                                "memo": .string("Receipt \(rcpt.filename)"),
                                                            ])
                                                        ]),
                                                    ],
                                                    actor: actor,
                                                    successMessage: "Approved receipt \(rcpt.filename)."
                                                )
                                                approvingReceiptId = nil
                                            }
                                        }
                                        .buttonStyle(.borderedProminent)
                                        .tint(Palette.enamel)
                                        .controlSize(.small)
                                        .disabled(approveAmount.trimmingCharacters(in: .whitespaces).isEmpty)
                                    }
                                    .padding(8)
                                    .background(.quaternary.opacity(0.35), in: RoundedRectangle(cornerRadius: 6))
                                }
                            }
                            .padding(.vertical, metrics.rowVerticalPadding)
                            Divider()
                        }
                    }
                }
            }

            if let boundaries = model.vaultSummary?.value?.providerBoundaries {
                BooksCard("Connections and imports") {
                    VStack(alignment: .leading, spacing: 6) {
                        boundaryRow("Ledger & SQLite", boundaries.localLedgerSqlite, tone: .pass)
                        boundaryRow("Statements", boundaries.statementImport, tone: .pass)
                        boundaryRow("Receipt OCR", boundaries.receiptOcr, tone: .pass)
                        boundaryRow("Live Bank Feeds", boundaries.liveBankFeeds, tone: .warning)
                        boundaryRow("Payment Links", boundaries.onlinePaymentLinks, tone: .warning)
                        boundaryRow("US Sales Tax", boundaries.usSalesTax, tone: .warning)
                        boundaryRow("Payroll", boundaries.payroll, tone: .warning)
                    }
                }
            }
        }
    }

    private func boundaryRow(_ label: String, _ detail: String, tone: BooksStatusTone) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: tone.symbol)
                .font(.caption)
                .foregroundStyle(tone.foreground)
                .padding(.top, 2)
            VStack(alignment: .leading, spacing: 1) {
                Text(label).font(.caption.weight(.semibold))
                Text(detail).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private var financialStatementsCard: some View {
        let tb = model.financialStatements?.value(for: "trial_balance")
        let isBalanced = tb?.value(for: "is_balanced")?.bool
        let debits = tb?.value(for: "total_debits")?.decimalString
        let credits = tb?.value(for: "total_credits")?.decimalString
        let pnl = model.financialStatements?.value(for: "income_statement")
        let cashSummary = model.financialStatements?.value(for: "cash_basis_summary")
        let bs = model.financialStatements?.value(for: "balance_sheet")
        let cf = model.financialStatements?.value(for: "cash_flow")

        let bankReceipts = cashSummary?.value(for: "cash_receipts_revenue")?.decimalString
        let bankDisbursements = cashSummary?.value(for: "cash_disbursements_expense")?.decimalString
        let netCashMovement = cashSummary?.value(for: "net_cash_income")?.decimalString
        let accrualRevenue = pnl?.value(for: "total_revenue")?.decimalString
        let accrualGrossProfit = pnl?.value(for: "gross_margin")?.decimalString
        let accrualNetIncome = pnl?.value(for: "net_income")?.decimalString

        return BooksCard("Financial statements", subtitle: "Compare accrual figures with bank activity for this month.") {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 10) {
                    Picker("View", selection: $model.basis) {
                        ForEach(BooksAccountingBasis.allCases) { b in
                            Text(b.label).tag(b)
                        }
                    }
                    .pickerStyle(.segmented)
                    .frame(width: 220)
                    .onChange(of: model.basis) {
                        Task { await model.refreshAll() }
                    }
                    Spacer()
                    if let cfOk = cf?.value(for: "reconciles_to_gl")?.bool {
                        BooksStatusPill(cfOk ? "Cash Flow Tied" : "Cash Flow Unbalanced", tone: cfOk ? .pass : .danger)
                    }
                    if let isBalanced {
                        BooksStatusPill(isBalanced ? "Trial Balance Balanced" : "Trial Balance Unbalanced", tone: isBalanced ? .pass : .danger)
                    } else {
                        BooksStatusPill("Not Loaded", tone: .neutral)
                    }
                }

                if model.basis == .cash {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 170), spacing: 10)], spacing: 10) {
                        BooksKpiTile(label: "Bank Receipts", value: BooksDecimal.formatMoney(bankReceipts, currency: model.currency), detail: "Operating inflows")
                        BooksKpiTile(label: "Bank Disbursements", value: BooksDecimal.formatMoney(bankDisbursements, currency: model.currency), detail: "Operating outflows")
                        BooksKpiTile(label: "Net Cash Movement", value: BooksDecimal.formatMoney(netCashMovement, currency: model.currency), detail: "Receipts − disbursements")
                        BooksKpiTile(label: "Accrual Net Income", value: BooksDecimal.formatMoney(accrualNetIncome, currency: model.currency), detail: "Distinguished from bank activity")
                        BooksKpiTile(label: "TB Debits", value: BooksDecimal.formatMoney(debits, currency: model.currency))
                        BooksKpiTile(label: "Total Assets", value: BooksDecimal.formatMoney(bs?.value(for: "total_assets")?.decimalString, currency: model.currency))
                    }
                    Text("Bank Activity tracks operating bank cash movement (excluding opening equity funding and bank-to-bank transfers) — it is not cash-basis taxable profit. Differences from Accrual Net Income reflect inventory still held on hand, unpaid payables/receivables, and sales tax collected.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                } else {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 170), spacing: 10)], spacing: 10) {
                        BooksKpiTile(label: "TB Debits", value: BooksDecimal.formatMoney(debits, currency: model.currency))
                        BooksKpiTile(label: "TB Credits", value: BooksDecimal.formatMoney(credits, currency: model.currency))
                        BooksKpiTile(label: "Total Assets", value: BooksDecimal.formatMoney(bs?.value(for: "total_assets")?.decimalString, currency: model.currency))
                        BooksKpiTile(label: "Revenue (Accrual)", value: BooksDecimal.formatMoney(accrualRevenue, currency: model.currency))
                        BooksKpiTile(label: "Gross Profit", value: BooksDecimal.formatMoney(accrualGrossProfit, currency: model.currency))
                        BooksKpiTile(label: "Accrual Net Income", value: BooksDecimal.formatMoney(accrualNetIncome, currency: model.currency))
                    }
                }
            }
        }
    }

    private var chartOfAccountsCard: some View {
        let nonZeroOrKey = model.accounts.filter {
            !$0.isSystem || !BooksDecimal.isZero($0.balance)
                || ["1100", "1150", "1200", "1300", "1320", "2050", "2100", "2110", "2200", "3000", "4000", "5000", "6200", "6210"].contains($0.code)
        }
        return BooksCard("Account balances", subtitle: "\(model.accounts.count) total accounts in this private vault") {
            if nonZeroOrKey.isEmpty {
                Text("No accounts loaded yet.").font(.callout).foregroundStyle(.secondary)
            } else {
                VStack(spacing: 0) {
                    ForEach(nonZeroOrKey) { acct in
                        HStack(spacing: 10) {
                            Text(acct.code).font(.callout.monospaced()).foregroundStyle(.secondary).frame(width: 56, alignment: .leading)
                            if renamingCode == acct.code {
                                TextField("New name", text: $renameDraft)
                                    .textFieldStyle(.roundedBorder)
                                    .frame(maxWidth: 220)
                                Button("Save") {
                                    let newName = renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                                    model.requestSignOff(
                                        BooksSignOffRequest(
                                            title: "Rename Account \(acct.code)",
                                            summary: "Rename \(acct.code) from '\(acct.name)' to '\(newName)' (historical postings preserved).",
                                            confirmLabel: "Sign Off & Rename"
                                        )
                                    ) { actor, _ in
                                        _ = try await model.performSignedOp(
                                            "books.accounts.rename",
                                            arguments: ["code": .string(acct.code), "new_name": .string(newName)],
                                            actor: actor,
                                            successMessage: "Renamed account \(acct.code) to \(newName)."
                                        )
                                        renamingCode = nil
                                    }
                                }
                                .buttonStyle(.borderedProminent)
                                .tint(Palette.enamel)
                                .controlSize(.small)
                                Button("Cancel") { renamingCode = nil }
                                    .buttonStyle(.bordered)
                                    .controlSize(.small)
                            } else {
                                Text(acct.name).font(metrics.bodyFont)
                            }
                            if !acct.active {
                                BooksStatusPill("Inactive", tone: .neutral)
                            }
                            Spacer()
                            if !acct.isSystem && renamingCode != acct.code {
                                Button("Rename") {
                                    renamingCode = acct.code
                                    renameDraft = acct.name
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)

                                Button(acct.active ? "Deactivate" : "Reactivate") {
                                    let nextActive = !acct.active
                                    model.requestSignOff(
                                        BooksSignOffRequest(
                                            title: "\(nextActive ? "Reactivate" : "Deactivate") Account \(acct.code)",
                                            summary: "\(nextActive ? "Reactivate" : "Deactivate") \(acct.code) \(acct.name). Prior ledger entries remain intact.",
                                            confirmLabel: "Sign Off"
                                        )
                                    ) { actor, _ in
                                        _ = try await model.performSignedOp(
                                            "books.accounts.deactivate",
                                            arguments: ["code": .string(acct.code), "active": .bool(nextActive)],
                                            actor: actor,
                                            successMessage: "\(nextActive ? "Reactivated" : "Deactivated") account \(acct.code)."
                                        )
                                    }
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                            Text(acct.role.replacingOccurrences(of: "_", with: " "))
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            Text(BooksDecimal.formatMoney(acct.balance, currency: model.currency))
                                .font(.callout.weight(.medium))
                                .numberRole()
                                .frame(minWidth: 110, alignment: .trailing)
                        }
                        .padding(.vertical, metrics.rowVerticalPadding)
                        Divider()
                    }
                }
            }
        }
    }

    private func ingestReceiptFromDisk() {
        guard let url = BooksVaultRegistry.chooseReceiptFile() else { return }
        let accessing = url.startAccessingSecurityScopedResource()
        defer { if accessing { url.stopAccessingSecurityScopedResource() } }
        guard let data = try? Data(contentsOf: url) else {
            model.errorBanner = "Couldn't read receipt file \(url.lastPathComponent)."
            return
        }
        let filename = url.lastPathComponent
        let mime = mimeType(for: filename)
        model.requestSignOff(
            BooksSignOffRequest(
                title: "Attach Receipt \(filename)",
                summary: "Store \(filename) privately in vault attachments (0600, SHA-256 deduplicated) and extract vendor/date/amount hints.",
                confirmLabel: "Sign Off & Attach"
            )
        ) { actor, _ in
            let text = await BooksReceiptText.read(data, mime: mime)
            _ = try await model.performSignedOp(
                "books.receipts.ingest",
                arguments: [
                    "filename": .string(filename),
                    "mime_type": .string(mime),
                    "content_base64": .string(data.base64EncodedString()),
                    "raw_text": .string(text),
                ],
                actor: actor,
                successMessage: text.isEmpty
                    ? "Attached \(filename). No text was detected. Enter the details for review."
                    : "Attached receipt \(filename) for review."
            )
        }
    }

    private func mimeType(for filename: String) -> String {
        switch (filename as NSString).pathExtension.lowercased() {
        case "pdf": "application/pdf"
        case "png": "image/png"
        case "jpg", "jpeg": "image/jpeg"
        case "json": "application/json"
        default: "text/plain"
        }
    }
}
