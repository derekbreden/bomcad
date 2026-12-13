import Design
import Engine
import SwiftUI
import UniformTypeIdentifiers

/// Stock, Serialized Builds & Isolated Next-Design Cost Comparison:
/// Shows actual part, lot, as-built revision, serials, build cost, customer sale & realized margin,
/// plus an isolated next-revision quote comparison that leaves posted profit untouched.
struct BooksBuildsMarginTab: View {
    @Bindable var model: BooksModel
    let onOpenPart3D: ((String) -> Void)?
    @Environment(\.booksMetrics) private var metrics

    // Build form (clean blank inputs — zero hardcoded example assumptions)
    @State private var woId = ""
    @State private var buildDate = ""
    @State private var componentPart = ""
    @State private var componentLot = ""
    @State private var finishedPart = ""
    @State private var revision = ""
    @State private var buildUnits = ""
    @State private var serialsText = ""

    // Isolated Next-Design Quote Comparison form
    @State private var proposalId = ""
    @State private var quoteBaselineWo = ""
    @State private var quoteProposedPart = ""
    @State private var quoteProposedRev = ""
    @State private var quoteUnits = ""
    @State private var quotePrice = ""
    @State private var quoteDate = ""
    @State private var quoteFitStatus = "unverified"
    @State private var quoteNotes = ""

    var body: some View {
        VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
            kpiStrip
            buildFormCard
            buildsAndMarginTable
            stockPositionsTable
            closeBackupRestoreCard
            nextDesignQuoteCard
        }
        .onAppear {
            if buildDate.isEmpty { buildDate = model.asOfDate }
            if quoteDate.isEmpty { quoteDate = model.asOfDate }
            if quoteBaselineWo.isEmpty, let first = model.buildMargins.first {
                quoteBaselineWo = first.workOrderId
            }
        }
    }

    private var kpiStrip: some View {
        let rawVal = model.accountBalance("1300") ?? "0.00"
        let wipVal = model.accountBalance("1310") ?? "0.00"
        let fgVal = model.accountBalance("1320") ?? "0.00"
        let cogs = model.accountBalance("5000") ?? "0.00"
        return LazyVGrid(columns: [GridItem(.adaptive(minimum: 180), spacing: 12)], spacing: 12) {
            BooksKpiTile(label: "Raw Stock (1300)", value: BooksDecimal.formatMoney(rawVal, currency: model.currency), detail: "\(model.stockRows.count) position(s)")
            BooksKpiTile(label: "Work in Process (1310)", value: BooksDecimal.formatMoney(wipVal, currency: model.currency), detail: "Open builds")
            BooksKpiTile(label: "Finished Goods (1320)", value: BooksDecimal.formatMoney(fgVal, currency: model.currency), detail: "Serialized stock")
            BooksKpiTile(label: "Cost of Sales (5000)", value: BooksDecimal.formatMoney(cogs, currency: model.currency), detail: "Shipped FIFO COGS")
        }
    }

    private var buildFormCard: some View {
        BooksCard("Record a build", subtitle: "Use stock from a lot and record the finished revision and serial numbers.") {
            VStack(alignment: .leading, spacing: 10) {
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                    GridRow {
                        TextField("Work Order", text: $woId, prompt: Text("WO-001")).textFieldStyle(.roundedBorder)
                        TextField("Date", text: $buildDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder)
                        TextField("Component Part", text: $componentPart, prompt: Text("PART-ID")).textFieldStyle(.roundedBorder)
                        TextField("Lot", text: $componentLot, prompt: Text("LOT-001")).textFieldStyle(.roundedBorder)
                    }
                    GridRow {
                        TextField("Finished Part", text: $finishedPart, prompt: Text("FG-PART (optional)")).textFieldStyle(.roundedBorder)
                        TextField("As-Built Rev", text: $revision, prompt: Text("R1")).textFieldStyle(.roundedBorder)
                        TextField("Units", text: $buildUnits, prompt: Text("Qty")).textFieldStyle(.roundedBorder)
                        TextField("Serials", text: $serialsText, prompt: Text("SN-01, SN-02, …")).textFieldStyle(.roundedBorder)
                    }
                }
                HStack {
                    Spacer()
                    Button("Record Build") {
                        let serialList = serialsText
                            .split(separator: ",")
                            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                            .filter { !$0.isEmpty }
                        let fg = finishedPart.trimmingCharacters(in: .whitespacesAndNewlines)
                        model.requestSignOff(
                            BooksSignOffRequest(
                                title: "Record Build \(woId) (\(revision))",
                                summary: "Issue \(buildUnits) × \(componentPart) from \(componentLot) and receive \(buildUnits) serialized unit(s) at revision \(revision).",
                                impactLines: [
                                    "261 Goods Issue from \(componentLot) (DR 1310 WIP / CR 1300 Raw)",
                                    "101-WO Serialized Receipt (\(serialList.prefix(4).joined(separator: ", "))\(serialList.count > 4 ? "…" : ""))",
                                ],
                                confirmLabel: "Sign Off & Record Build"
                            )
                        ) { actor, _ in
                            _ = try await model.performSignedOp(
                                "books.builds.record",
                                arguments: [
                                    "work_order_id": .string(woId),
                                    "date": .string(buildDate),
                                    "component_part": .string(componentPart),
                                    "component_lot": .string(componentLot),
                                    "finished_part": .string(fg),
                                    "revision": .string(revision),
                                    "units": .string(buildUnits),
                                    "serials": .array(serialList.map(JSONValue.string)),
                                ],
                                actor: actor,
                                successMessage: "Recorded serialized build \(woId) (Rev \(revision))."
                            )
                            quoteBaselineWo = woId
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.enamel)
                    .disabled(woId.isEmpty || componentPart.isEmpty || componentLot.isEmpty || revision.isEmpty || buildUnits.isEmpty)
                }
            }
        }
    }

    private var buildsAndMarginTable: some View {
        BooksCard("Builds, sales and margin", subtitle: "Actual part, lot, as-built revision, serials, unit cost, and linked sale margin from posted records.") {
            if model.buildMargins.isEmpty {
                Text("No builds recorded yet.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                VStack(spacing: 0) {
                    ForEach(model.buildMargins) { row in
                        VStack(alignment: .leading, spacing: 5) {
                            HStack(spacing: 10) {
                                Text(row.workOrderId).font(.callout.weight(.semibold)).monospaced()
                                BooksStatusPill("Rev \(row.revision)", tone: .neutral)
                                Text("\(row.componentPart) · Lot \(row.componentLot) → \(row.finishedPart)")
                                    .font(.callout)
                                    .foregroundStyle(.secondary)
                                Spacer()
                                if let onOpenPart3D {
                                    Button("Inspect 3D") { onOpenPart3D(row.componentPart) }
                                        .buttonStyle(.bordered)
                                        .controlSize(.small)
                                }
                                ForEach(row.invoiceIds, id: \.self) { invId in
                                    Button("Invoice \(invId) PDF") {
                                        Task { await model.openInvoicePDFEvidence(invoiceId: invId) }
                                    }
                                    .buttonStyle(.bordered)
                                    .controlSize(.small)
                                }
                                Text("\(BooksDecimal.formatQty(row.unitsBuilt)) built @ \(BooksDecimal.formatMoney(row.actualUnitCost, currency: model.currency))")
                                    .font(.callout.weight(.medium))
                                    .numberRole()
                            }
                            HStack(spacing: 14) {
                                if !row.serials.isEmpty {
                                    Text("Serials: \(row.serials.joined(separator: ", "))")
                                        .font(.caption.monospaced())
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                }
                                Spacer()
                                if !BooksDecimal.isZero(row.unitsShipped) || !BooksDecimal.isZero(row.invoicedRevenue) {
                                    Text("Shipped \(BooksDecimal.formatQty(row.unitsShipped)) · Sales \(BooksDecimal.formatMoney(row.invoicedRevenue, currency: model.currency)) · COGS \(BooksDecimal.formatMoney(row.actualCogs, currency: model.currency)) · Margin \(BooksDecimal.formatMoney(row.grossProfit, currency: model.currency))" + (row.grossMarginPct.map { " (\($0))" } ?? ""))
                                        .font(.caption.weight(.semibold))
                                        .numberRole()
                                        .foregroundStyle(BooksDecimal.isPositive(row.grossProfit) ? Palette.pass : Palette.warning)
                                }
                            }
                        }
                        .padding(.vertical, metrics.rowVerticalPadding)
                        Divider()
                    }
                }
            }
        }
    }

    private var stockPositionsTable: some View {
        BooksCard("Stock on hand", subtitle: model.stockGlTieOut.map { "GL Inventory Tie-Out: \(BooksDecimal.formatMoney($0, currency: model.currency))" }) {
            if model.stockRows.isEmpty {
                Text("No inventory on hand.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                VStack(spacing: 0) {
                    ForEach(model.stockRows) { row in
                        HStack(spacing: 12) {
                            Text(row.partId).font(.callout.weight(.semibold)).monospaced()
                            BooksStatusPill(row.inventoryClass.uppercased(), tone: .neutral)
                            if let lot = row.lotId {
                                Text("Lot \(lot)").font(.caption.monospaced()).foregroundStyle(.secondary)
                            }
                            if let serial = row.serialNo {
                                Text("SN \(serial)").font(.caption.monospaced()).foregroundStyle(.secondary)
                            }
                            Spacer()
                            if let avg = row.averageUnitCost {
                                Text("@ \(BooksDecimal.formatMoney(avg, currency: model.currency))")
                                    .font(.caption)
                                    .numberRole()
                                    .foregroundStyle(.secondary)
                            }
                            Text("\(BooksDecimal.formatQty(row.onHand)) on hand")
                                .font(.callout)
                                .numberRole()
                            Text(BooksDecimal.formatMoney(row.totalValue, currency: model.currency))
                                .font(.callout.weight(.medium))
                                .numberRole()
                                .frame(minWidth: 92, alignment: .trailing)
                        }
                        .padding(.vertical, metrics.rowVerticalPadding)
                        Divider()
                    }
                }
            }
        }
    }

    private var closeBackupRestoreCard: some View {
        let parts = model.asOfPeriodParts
        let periodLabel = parts.map { String(format: "%04d-%02d", $0.year, $0.month) } ?? model.asOfDate

        return BooksCard("Month end", subtitle: "Close the month, export records or restore a backup in a new folder.") {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 10) {
                    Button("Close Month (\(periodLabel))") {
                        guard let parts else {
                            model.errorBanner = "Enter a valid YYYY-MM-DD As-Of date first."
                            return
                        }
                        model.requestSignOff(
                            BooksSignOffRequest(
                                title: "Close Accounting Month \(periodLabel)",
                                summary: "Verify Trial Balance and completed bank/card reconciliations, then seal period \(periodLabel) in this private vault.",
                                confirmLabel: "Sign Off & Close Month"
                            )
                        ) { actor, _ in
                            let reply = try await model.performSignedOp(
                                "books.period.close",
                                arguments: [
                                    "year": .number(Double(parts.year)),
                                    "month": .number(Double(parts.month)),
                                    "require_bank_reconciliation": .bool(true),
                                ],
                                actor: actor,
                                successMessage: "Closed period \(periodLabel)."
                            )
                            model.lastCloseReport = reply
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.enamel)
                    .disabled(parts == nil || model.periodStatus == "closed")

                    Button("Accountant package…") {
                        if let dir = BooksVaultRegistry.chooseNewVaultFolder(suggestedName: "Accountant-Package-\(periodLabel)") {
                            Task {
                                do { try await model.exportAccountantPackage(to: dir) }
                                catch is CancellationError {}
                                catch { model.errorBanner = EngineError(error).description }
                            }
                        }
                    }
                    .buttonStyle(.bordered)

                    Button("Back up…") {
                        if let dest = BooksVaultRegistry.chooseSaveFile(
                            title: "Export Verified Vault Backup",
                            defaultName: "books-vault-\(periodLabel).tar.gz",
                            contentType: UTType(filenameExtension: "gz") ?? .gzip
                        ) {
                            Task {
                                do { try await model.exportVaultBackup(to: dest) }
                                catch is CancellationError {}
                                catch { model.errorBanner = EngineError(error).description }
                            }
                        }
                    }
                    .buttonStyle(.bordered)

                    Button("Restore…") {
                        guard let archive = BooksVaultRegistry.chooseBackupArchiveToRestore(),
                              let dest = BooksVaultRegistry.chooseNewVaultFolder(suggestedName: "Restored-Books-\(periodLabel)")
                        else { return }
                        Task {
                            do { try await model.restoreVaultBackup(archiveURL: archive, to: dest) }
                            catch is CancellationError {}
                            catch { model.errorBanner = EngineError(error).description }
                        }
                    }
                    .buttonStyle(.bordered)
                }

                if let exp = model.lastExportReport {
                    HStack(spacing: 8) {
                        BooksStatusPill("Backup Exported", tone: .pass)
                        Text("\(exp.manifest.eventCount) events · SHA-256 \(exp.archiveSha256.prefix(16))…")
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                        Spacer()
                        Button("Reveal in Finder") {
                            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: exp.archivePath)])
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                }

                if let rst = model.lastRestoreReport {
                    HStack(spacing: 8) {
                        BooksStatusPill(
                            rst.trialBalanceBalanced ? "Restored & Verified" : "Restore Imbalance",
                            tone: rst.trialBalanceBalanced ? .pass : .danger
                        )
                        Text("\(rst.verifiedFileCount) files · \(rst.verifiedEventCount) events · TB \(BooksDecimal.formatMoney(rst.trialBalanceDebits, currency: model.currency))")
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
    }

    private var nextDesignQuoteCard: some View {
        BooksCard("Compare the next revision", subtitle: "Compares a candidate revision quote against actual posted build costs without touching closed or current books.") {
            VStack(alignment: .leading, spacing: 12) {
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                    GridRow {
                        TextField("Proposal ID", text: $proposalId, prompt: Text("PROP-R2")).textFieldStyle(.roundedBorder)
                        TextField("Baseline WO", text: $quoteBaselineWo, prompt: Text("WO-001")).textFieldStyle(.roundedBorder)
                        TextField("Proposed Part", text: $quoteProposedPart, prompt: Text("PART-R2")).textFieldStyle(.roundedBorder)
                        TextField("Proposed Rev", text: $quoteProposedRev, prompt: Text("R2")).textFieldStyle(.roundedBorder)
                    }
                    GridRow {
                        TextField("Next Batch Units", text: $quoteUnits, prompt: Text("Units")).textFieldStyle(.roundedBorder)
                        TextField("Proposed Unit Price", text: $quotePrice, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                        Picker("Fit Status", selection: $quoteFitStatus) {
                            Text("Fit: Unverified").tag("unverified")
                            Text("Fit: Verified").tag("verified")
                            Text("Fit: Blocked").tag("blocked")
                        }
                        .labelsHidden()
                        Button("Compare Quote") {
                            let pid = proposalId.trimmingCharacters(in: .whitespaces).isEmpty ? "PROP-\(quoteProposedRev)" : proposalId
                            model.requestSignOff(
                                BooksSignOffRequest(
                                    title: "Evaluate Isolated Quote \(pid)",
                                    summary: "Compare \(quoteUnits) × \(quoteProposedPart) (\(quoteProposedRev)) at \(BooksDecimal.formatMoney(quotePrice, currency: model.currency)) against actual \(quoteBaselineWo) unit cost.",
                                    impactLines: [
                                        "Zero change to posted journals, inventory value, or historical profit",
                                        "Records isolated non-GL comparison proposal \(pid)",
                                    ],
                                    confirmLabel: "Sign Off & Evaluate"
                                )
                            ) { actor, note in
                                _ = try await model.evaluateFutureQuote(
                                    proposalId: pid,
                                    date: quoteDate.isEmpty ? model.asOfDate : quoteDate,
                                    baselineWorkOrderId: quoteBaselineWo,
                                    proposedRevision: quoteProposedRev,
                                    proposedPartId: quoteProposedPart,
                                    plannedUnits: quoteUnits,
                                    proposedUnitPrice: quotePrice,
                                    physicalFitStatus: quoteFitStatus,
                                    notes: note.isEmpty ? quoteNotes : note,
                                    actor: actor
                                )
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(Palette.enamel)
                        .disabled(quoteBaselineWo.isEmpty || quoteProposedPart.isEmpty || quoteProposedRev.isEmpty || quoteUnits.isEmpty || quotePrice.isEmpty)
                    }
                }

                ForEach(model.futureQuotes) { quote in
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text("\(quote.proposalId): \(quote.baselineWorkOrderId) (\(quote.baselineRevision)) → \(quote.proposedPartId) (\(quote.proposedRevision))")
                                .font(.subheadline.weight(.semibold))
                            Spacer()
                            BooksStatusPill("Fit \(quote.physicalFitStatus)", tone: quote.physicalFitStatus == "verified" ? .pass : (quote.physicalFitStatus == "blocked" ? .danger : .warning))
                            BooksStatusPill(quote.postedToLedger ? "Posted" : "Isolated (Not Posted)", tone: quote.postedToLedger ? .danger : .pass)
                        }
                        LazyVGrid(columns: [GridItem(.adaptive(minimum: 175), spacing: 10)], spacing: 10) {
                            BooksKpiTile(label: "Actual \(quote.baselineRevision) Unit Cost", value: BooksDecimal.formatMoney(quote.baselineActualUnitCost, currency: model.currency), detail: "Batch cost \(BooksDecimal.formatMoney(quote.baselineCostForPlannedUnits, currency: model.currency))")
                            BooksKpiTile(label: "Proposed \(quote.proposedRevision) Quote", value: BooksDecimal.formatMoney(quote.proposedUnitPrice, currency: model.currency), detail: "Next \(BooksDecimal.formatQty(quote.plannedUnits)) units = \(BooksDecimal.formatMoney(quote.proposedCostForPlannedUnits, currency: model.currency))")
                            BooksKpiTile(label: "Possible Future Savings", value: BooksDecimal.formatMoney(quote.possibleSavings, currency: model.currency), detail: "Prospective only", tone: .warning)
                            BooksKpiTile(label: "Change to Historical Profit", value: BooksDecimal.formatMoney(quote.changeToHistoricalProfit, currency: model.currency), detail: "Net income preserved: \(BooksDecimal.formatMoney(quote.historicalClosedNetIncome, currency: model.currency))", tone: BooksDecimal.isZero(quote.changeToHistoricalProfit) ? .pass : .danger)
                        }
                        VStack(alignment: .leading, spacing: 4) {
                            Text("What is still uncertain").font(.caption.weight(.semibold)).foregroundStyle(Palette.warning)
                            ForEach(Array(quote.uncertainties.enumerated()), id: \.offset) { _, u in
                                Text("• \(u)").font(.caption).foregroundStyle(.secondary)
                            }
                        }
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Palette.warning.opacity(0.10), in: RoundedRectangle(cornerRadius: 8))
                    }
                    .padding(.top, 6)
                }
            }
        }
    }
}
