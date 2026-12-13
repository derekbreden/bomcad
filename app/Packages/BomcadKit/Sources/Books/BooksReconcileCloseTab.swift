import AppKit
import Design
import Engine
import SwiftUI

struct BooksReconcileCloseTab: View {
    @Bindable var model: BooksModel
    @Environment(\.booksMetrics) private var metrics

    @State private var statementOpening = ""
    @State private var statementClosing = ""
    @State private var createMatchExpenseAccount = "6210"
    @State private var reopenReason = "Post adjustment or review entry"

    var body: some View {
        VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
            reconcileHeaderCard
            statementLinesCard
        }
        .onChange(of: model.reconciliation, initial: true) { _, rec in
            if let rec {
                if statementOpening.isEmpty { statementOpening = rec.statementOpening }
                if statementClosing.isEmpty { statementClosing = rec.statementClosing }
            }
        }
    }

    private var reconcileHeaderCard: some View {
        let rec = model.reconciliation
        let diff = rec?.booksMinusStatement ?? "0.00"
        let diffTone: BooksStatusTone = rec == nil
            ? .neutral
            : (rec!.isMissingStatement
                ? .warning
                : (rec!.isReconciled || (BooksDecimal.isZero(diff) && rec!.unmatchedCount == 0) ? .pass : .warning))

        return BooksCard("Bank and card statements", subtitle: "Import CSV, OFX, QFX or JSON. Duplicate lines are skipped.") {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 10) {
                    Picker("Account", selection: $model.selectedReconcileAccount) {
                        Text("1100 Checking").tag("1100")
                        Text("2050 Credit Card").tag("2050")
                        ForEach(model.accounts.filter { ($0.role == "bank" || $0.role == "credit_card") && $0.code != "1100" && $0.code != "2050" }) { acct in
                            Text("\(acct.code) \(acct.name)").tag(acct.code)
                        }
                    }
                    .frame(width: 200)
                    .onChange(of: model.selectedReconcileAccount) {
                        statementOpening = ""
                        statementClosing = ""
                        Task { await model.refreshReconciliationAndStatements() }
                    }

                    TextField("Opening", text: $statementOpening, prompt: Text("Opening")).textFieldStyle(.roundedBorder).frame(width: 96)
                    TextField("Closing", text: $statementClosing, prompt: Text("Closing")).textFieldStyle(.roundedBorder).frame(width: 96)

                    Button {
                        importStatementFromFile()
                    } label: {
                        Label("Import Statement File…", systemImage: "square.and.arrow.down")
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.enamel)

                    Spacer()

                    if let rec {
                        BooksStatusPill(rec.status, tone: diffTone)
                    }
                }

                if let summary = model.lastStatementImportSummary {
                    Text(summary)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                if let rec {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 165), spacing: 10)], spacing: 10) {
                        BooksKpiTile(label: "Statement Closing", value: BooksDecimal.formatMoney(rec.statementClosing, currency: model.currency), detail: "Opening \(BooksDecimal.formatMoney(rec.statementOpening, currency: model.currency))")
                        BooksKpiTile(label: "Books Balance", value: BooksDecimal.formatMoney(rec.booksBalance, currency: model.currency), detail: "Cleared \(BooksDecimal.formatMoney(rec.clearedBalance, currency: model.currency))")
                        BooksKpiTile(
                            label: "Books − Statement",
                            value: BooksDecimal.formatMoney(rec.booksMinusStatement, currency: model.currency),
                            detail: "Rec diff \(BooksDecimal.formatMoney(rec.reconciliationDifference, currency: model.currency)) · \(rec.unmatchedCount) unmatched",
                            tone: diffTone
                        )
                    }

                    if rec.isMissingStatement {
                        HStack(alignment: .top, spacing: 8) {
                            Image(systemName: "doc.badge.exclamationmark").foregroundStyle(Palette.warning)
                            Text("Incomplete: no bank or card statement has been imported for \(rec.accountCode) (\(rec.accountName)) through \(rec.cutoffDate). Import a CSV, OFX, QFX, or JSON statement file before completing reconciliation.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Palette.warning.opacity(0.10), in: RoundedRectangle(cornerRadius: 8))
                    }

                    if !rec.outstandingItems.isEmpty {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Outstanding book entries not yet cleared on statement (\(rec.outstandingItems.count))")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(Palette.warning)
                            ForEach(rec.outstandingItems) { item in
                                HStack(spacing: 8) {
                                    Text(item.postingDate).font(.caption.monospaced()).foregroundStyle(.secondary)
                                    Text(item.reference.isEmpty ? item.journalEntryId : item.reference).font(.caption.monospaced())
                                    Text(item.memo).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                                    Spacer()
                                    Text(BooksDecimal.formatMoney(item.signedImpact, currency: model.currency))
                                        .font(.caption.weight(.medium))
                                        .numberRole()
                                }
                            }
                        }
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Palette.warning.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
                    }

                    if !rec.modifiedClearedWarnings.isEmpty {
                        VStack(alignment: .leading, spacing: 4) {
                            ForEach(Array(rec.modifiedClearedWarnings.enumerated()), id: \.offset) { _, w in
                                Label(w, systemImage: "exclamationmark.triangle.fill")
                                    .font(.caption)
                                    .foregroundStyle(Palette.fail)
                            }
                        }
                    }

                    HStack(spacing: 10) {
                        Button("Complete Reconciliation") {
                            let openingVal = statementOpening.isEmpty ? rec.statementOpening : statementOpening
                            let closingVal = statementClosing.isEmpty ? rec.statementClosing : statementClosing
                            let recId = "REC-\(rec.accountCode)-\(model.asOfDate)"
                            model.requestSignOff(
                                BooksSignOffRequest(
                                    title: "Complete Reconciliation (\(rec.accountCode))",
                                    summary: "Lock statement reconciliation \(recId) for \(rec.accountName) through \(model.asOfDate) with difference \(BooksDecimal.formatMoney(rec.reconciliationDifference, currency: model.currency)).",
                                    confirmLabel: "Sign Off & Lock Reconciliation"
                                )
                            ) { actor, _ in
                                _ = try await model.performSignedOp(
                                    "books.reconcile.complete",
                                    arguments: [
                                        "reconciliation_id": .string(recId),
                                        "account_code": .string(model.selectedReconcileAccount),
                                        "cutoff_date": .string(model.asOfDate),
                                        "statement_opening": .string(openingVal),
                                        "statement_closing": .string(closingVal),
                                    ],
                                    actor: actor,
                                    successMessage: "Completed reconciliation \(recId)."
                                )
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(Palette.enamel)
                        .disabled(!rec.canComplete)

                        if let closedId = rec.closedReconciliationId {
                            Button("Reopen Reconciliation (\(closedId))") {
                                model.requestSignOff(
                                    BooksSignOffRequest(
                                        title: "Reopen Reconciliation \(closedId)",
                                        summary: "Create an audited reopen event for \(rec.accountName) (\(closedId)).",
                                        confirmLabel: "Sign Off & Reopen",
                                        isDestructive: true
                                    )
                                ) { actor, note in
                                    _ = try await model.performSignedOp(
                                        "books.reconcile.reopen",
                                        arguments: [
                                            "reconciliation_id": .string(closedId),
                                            "reason": .string(note.isEmpty ? reopenReason : note),
                                        ],
                                        actor: actor,
                                        successMessage: "Reopened reconciliation \(closedId)."
                                    )
                                }
                            }
                            .buttonStyle(.bordered)
                        }
                    }
                }
            }
        }
    }

    private var statementLinesCard: some View {
        BooksCard("Statement lines", subtitle: "Match to existing ledger postings (no duplicates) or post & match missing bank fees directly.") {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    Text("Missing-item category:").font(.caption).foregroundStyle(.secondary)
                    TextField("6210", text: $createMatchExpenseAccount)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 72)
                    Text("Used when clicking 'Record & Match' on an unmatched bank fee or charge.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                if model.statementLines.isEmpty {
                    Text("No statement lines imported for account \(model.selectedReconcileAccount).")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    VStack(spacing: 0) {
                        ForEach(model.statementLines) { line in
                            HStack(spacing: 10) {
                                Text(line.date).font(.caption.monospaced()).foregroundStyle(.secondary).frame(width: 84, alignment: .leading)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(line.description).font(metrics.bodyFont)
                                    if let matched = line.matchedJournalId {
                                        Text("Matched to journal \(matched)")
                                            .font(.caption.monospaced())
                                            .foregroundStyle(Palette.pass)
                                    } else if let suggested = line.suggestedJournalId {
                                        Text("Suggested match: \(suggested) \(line.suggestedReason ?? "")")
                                            .font(.caption)
                                            .foregroundStyle(Palette.marine)
                                    }
                                }
                                Spacer()
                                if let att = line.attachmentId {
                                    Button("Evidence") {
                                        Task { await model.openAttachmentEvidence(attachmentId: att, title: "Statement \(line.date)") }
                                    }
                                    .buttonStyle(.bordered)
                                    .controlSize(.small)
                                }
                                if line.matchedJournalId == nil && !line.removed {
                                    if let suggested = line.suggestedJournalId {
                                        Button("Match") {
                                            model.requestSignOff(
                                                BooksSignOffRequest(
                                                    title: "Match Statement Line \(line.lineId)",
                                                    summary: "Link statement line '\(line.description)' (\(BooksDecimal.formatMoney(line.amount, currency: model.currency))) to posted journal \(suggested) without creating a duplicate.",
                                                    confirmLabel: "Sign Off & Match"
                                                )
                                            ) { actor, _ in
                                                _ = try await model.performSignedOp(
                                                    "books.statements.match",
                                                    arguments: [
                                                        "line_id": .string(line.lineId),
                                                        "journal_entry_id": .string(suggested),
                                                    ],
                                                    actor: actor,
                                                    successMessage: "Matched statement line \(line.lineId) to \(suggested)."
                                                )
                                            }
                                        }
                                        .buttonStyle(.borderedProminent)
                                        .tint(Palette.enamel)
                                        .controlSize(.small)
                                    }
                                    Button("Record & Match") {
                                        model.requestSignOff(
                                            BooksSignOffRequest(
                                                title: "Record & Match '\(line.description)'",
                                                summary: "Post missing entry (\(BooksDecimal.formatMoney(line.amount, currency: model.currency))) to account \(createMatchExpenseAccount) and match statement line \(line.lineId).",
                                                impactLines: ["Posts counterpart to \(createMatchExpenseAccount)", "Marks statement line \(line.lineId) matched"],
                                                confirmLabel: "Sign Off & Record"
                                            )
                                        ) { actor, _ in
                                            _ = try await model.performSignedOp(
                                                "books.statements.create_and_match",
                                                arguments: [
                                                    "line_id": .string(line.lineId),
                                                    "category_account": .string(createMatchExpenseAccount),
                                                    "memo": .string(line.description),
                                                ],
                                                actor: actor,
                                                successMessage: "Recorded and matched '\(line.description)'."
                                            )
                                        }
                                    }
                                    .buttonStyle(.bordered)
                                    .controlSize(.small)
                                }
                                Text(BooksDecimal.formatMoney(line.amount, currency: model.currency))
                                    .font(.callout.weight(.medium))
                                    .numberRole()
                                    .frame(minWidth: 92, alignment: .trailing)
                                BooksStatusPill(line.removed ? "Removed" : (line.pending ? "Pending" : line.status))
                            }
                            .padding(.vertical, metrics.rowVerticalPadding)
                            Divider()
                        }
                    }
                }
            }
        }
    }

    private func importStatementFromFile() {
        guard let url = BooksVaultRegistry.chooseStatementFile() else { return }
        let accessing = url.startAccessingSecurityScopedResource()
        defer { if accessing { url.stopAccessingSecurityScopedResource() } }
        guard let text = try? String(contentsOf: url, encoding: .utf8) else {
            model.errorBanner = "Couldn't read statement file \(url.lastPathComponent)."
            return
        }
        let ext = url.pathExtension.lowercased()
        let format = (ext == "ofx" || ext == "qfx") ? "ofx" : (ext == "json" ? "json_lines" : "csv")
        let filename = url.lastPathComponent
        model.requestSignOff(
            BooksSignOffRequest(
                title: "Import Statement \(filename)",
                summary: "Import \(format.uppercased()) statement into account \(model.selectedReconcileAccount). Duplicate lines from re-imports are skipped automatically.",
                confirmLabel: "Sign Off & Import"
            )
        ) { actor, _ in
            var args: [String: JSONValue] = [
                "account_code": .string(model.selectedReconcileAccount),
                "format": .string(format),
                "source_label": .string(filename),
                "raw_content": .string(text),
                "period_end": .string(model.asOfDate),
            ]
            if !statementOpening.trimmingCharacters(in: .whitespaces).isEmpty {
                args["opening_balance"] = .string(statementOpening.trimmingCharacters(in: .whitespaces))
            }
            if !statementClosing.trimmingCharacters(in: .whitespaces).isEmpty {
                args["closing_balance"] = .string(statementClosing.trimmingCharacters(in: .whitespaces))
            }
            let reply = try await model.performSignedOp(
                "books.statements.import",
                arguments: args,
                actor: actor,
                successMessage: "Imported statement \(filename)."
            )
            let added = reply.value(for: "imported_count")?.intValue ?? 0
            let dupes = reply.value(for: "duplicate_skipped_count")?.intValue ?? 0
            model.lastStatementImportSummary = "Last import (\(filename)): \(added) new line(s), \(dupes) duplicate(s) skipped."
        }
    }
}
