import Design
import Engine
import SwiftUI

/// Money Out workflow: Purchase Orders, Goods Receipts (lots & FIFO), Vendor Bills & Credits,
/// Bill Payments (Bank or Card), and Internal Transfers (Checking -> Card / Savings).
struct BooksMoneyOutTab: View {
    @Bindable var model: BooksModel
    @Environment(\.booksMetrics) private var metrics

    // PO form (blank placeholders — zero assumptions about example case values)
    @State private var poId = ""
    @State private var poDate = ""
    @State private var poVendorId = ""
    @State private var poVendorName = ""
    @State private var poPartId = ""
    @State private var poDescription = ""
    @State private var poQuantity = ""
    @State private var poUnitPrice = ""

    // Receive PO form
    @State private var recId = ""
    @State private var recPoId = ""
    @State private var recDate = ""
    @State private var recLotId = ""
    @State private var recQty = ""

    // Vendor Bill form
    @State private var billId = ""
    @State private var billDate = ""
    @State private var billVendorId = ""
    @State private var billVendorName = ""
    @State private var billReference = ""
    @State private var billReceiptId = ""
    @State private var billOffsetAccount = "2110"
    @State private var billAmount = ""
    @State private var billDescription = ""

    // Pay Bill form
    @State private var payId = ""
    @State private var payBillId = ""
    @State private var payDate = ""
    @State private var payAmount = ""
    @State private var payFromAccount = "2050"

    // Transfer form
    @State private var xferId = ""
    @State private var xferDate = ""
    @State private var xferFrom = "1100"
    @State private var xferTo = "2050"
    @State private var xferAmount = ""
    @State private var xferMemo = ""

    var body: some View {
        VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
            kpiStrip

            ViewThatFits(in: .horizontal) {
                HStack(alignment: .top, spacing: metrics.sectionSpacing) {
                    purchaseAndReceiveCard.frame(maxWidth: .infinity)
                    billAndPayCard.frame(maxWidth: .infinity)
                }
                VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                    purchaseAndReceiveCard
                    billAndPayCard
                }
            }

            transferCard
            vendorBillsTable
        }
        .onAppear {
            let today = model.asOfDate
            if poDate.isEmpty { poDate = today }
            if recDate.isEmpty { recDate = today }
            if billDate.isEmpty { billDate = today }
            if payDate.isEmpty { payDate = today }
            if xferDate.isEmpty { xferDate = today }
        }
    }

    private var kpiStrip: some View {
        let ap = model.accountBalance("2100") ?? "0.00"
        let grir = model.accountBalance("2110") ?? "0.00"
        let card = model.accountBalance("2050") ?? "0.00"
        let checking = model.accountBalance("1100") ?? "0.00"
        return LazyVGrid(columns: [GridItem(.adaptive(minimum: 180), spacing: 12)], spacing: 12) {
            BooksKpiTile(label: "Checking (1100)", value: BooksDecimal.formatMoney(checking, currency: model.currency), detail: "Bank cash")
            BooksKpiTile(label: "Vendor Payables (2100)", value: BooksDecimal.formatMoney(ap, currency: model.currency), detail: "\(model.bills.count) recorded bill(s)", tone: BooksDecimal.isZero(ap) ? .pass : .warning)
            BooksKpiTile(label: "Receipt Clearing (2110)", value: BooksDecimal.formatMoney(grir, currency: model.currency), detail: "Unbilled receipts", tone: BooksDecimal.isZero(grir) ? .pass : .warning)
            BooksKpiTile(label: "Credit Card (2050)", value: BooksDecimal.formatMoney(card, currency: model.currency), detail: "Card liability", tone: BooksDecimal.isZero(card) ? .pass : .warning)
        }
    }

    private var purchaseAndReceiveCard: some View {
        BooksCard("1. Order & Receive Inventory", subtitle: "Creates a PO and posts a 101 StockLedger lot receipt (DR 1300 Inventory, CR 2110 Receipt Clearing).") {
            VStack(alignment: .leading, spacing: 12) {
                Text("Purchase Order").font(.subheadline.weight(.semibold))
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                    GridRow {
                        TextField("PO ID", text: $poId, prompt: Text("PO-001")).textFieldStyle(.roundedBorder)
                        TextField("Date", text: $poDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder)
                        TextField("Part ID", text: $poPartId, prompt: Text("PART-ID")).textFieldStyle(.roundedBorder)
                    }
                    GridRow {
                        TextField("Vendor", text: $poVendorName, prompt: Text("Supplier name")).textFieldStyle(.roundedBorder)
                        TextField("Qty", text: $poQuantity, prompt: Text("Qty")).textFieldStyle(.roundedBorder)
                        TextField("Unit Price", text: $poUnitPrice, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                    }
                }
                HStack {
                    Spacer()
                    Button("Create Purchase Order") {
                        let vid = poVendorId.trimmingCharacters(in: .whitespaces).isEmpty ? "V-SUPPLIER" : poVendorId
                        let vname = poVendorName.trimmingCharacters(in: .whitespaces).isEmpty ? "Primary Supplier" : poVendorName
                        model.requestSignOff(
                            BooksSignOffRequest(
                                title: "Create Purchase Order \(poId)",
                                summary: "Order \(poQuantity) × \(poPartId) at \(BooksDecimal.formatMoney(poUnitPrice, currency: model.currency)) each from \(vname).",
                                impactLines: ["Creates PO \(poId) on \(poDate)", "No GL posting until receipt or bill"],
                                confirmLabel: "Sign Off & Create PO"
                            )
                        ) { actor, _ in
                            _ = try await model.performSignedOp(
                                "books.po.create",
                                arguments: [
                                    "po_id": .string(poId),
                                    "date": .string(poDate),
                                    "vendor_id": .string(vid),
                                    "vendor_name": .string(vname),
                                    "part_id": .string(poPartId),
                                    "description": .string(poDescription.isEmpty ? "Purchase \(poPartId)" : poDescription),
                                    "quantity": .string(poQuantity),
                                    "unit_price": .string(poUnitPrice),
                                ],
                                actor: actor,
                                successMessage: "Created PO \(poId)."
                            )
                            recPoId = poId
                            recQty = poQuantity
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.enamel)
                    .disabled(poId.isEmpty || poPartId.isEmpty || poQuantity.isEmpty || poUnitPrice.isEmpty)
                }

                Divider()

                Text("Receive Against PO").font(.subheadline.weight(.semibold))
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                    GridRow {
                        TextField("Receipt ID", text: $recId, prompt: Text("REC-001")).textFieldStyle(.roundedBorder)
                        TextField("PO ID", text: $recPoId, prompt: Text("PO-001")).textFieldStyle(.roundedBorder)
                        TextField("Date", text: $recDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder)
                    }
                    GridRow {
                        TextField("Lot ID", text: $recLotId, prompt: Text("LOT-001")).textFieldStyle(.roundedBorder)
                        TextField("Qty Received", text: $recQty, prompt: Text("Qty")).textFieldStyle(.roundedBorder)
                        Button("Receive Lot") {
                            model.requestSignOff(
                                BooksSignOffRequest(
                                    title: "Post Goods Receipt \(recId)",
                                    summary: "Receive \(recQty) units on \(recPoId) into lot \(recLotId).",
                                    impactLines: [
                                        "Posts 101 stock movement into StockLedger (lot \(recLotId))",
                                        "DR 1300 Raw Inventory / CR 2110 Receipt Clearing",
                                    ],
                                    confirmLabel: "Sign Off & Receive"
                                )
                            ) { actor, _ in
                                _ = try await model.performSignedOp(
                                    "books.po.receive",
                                    arguments: [
                                        "receipt_id": .string(recId),
                                        "po_id": .string(recPoId),
                                        "date": .string(recDate),
                                        "lot_id": .string(recLotId),
                                        "quantity": .string(recQty),
                                    ],
                                    actor: actor,
                                    successMessage: "Posted receipt \(recId) into lot \(recLotId)."
                                )
                                billReceiptId = recId
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(Palette.enamel)
                        .disabled(recId.isEmpty || recPoId.isEmpty || recLotId.isEmpty || recQty.isEmpty)
                    }
                }
            }
        }
    }

    private var billAndPayCard: some View {
        BooksCard("2. Record Vendor Bill & Pay", subtitle: "Matches receipt clearing (2110) or posts direct expense, then pays from Bank or Card.") {
            VStack(alignment: .leading, spacing: 12) {
                Text("Vendor Bill").font(.subheadline.weight(.semibold))
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                    GridRow {
                        TextField("Bill ID", text: $billId, prompt: Text("BILL-001")).textFieldStyle(.roundedBorder)
                        TextField("Date", text: $billDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder)
                        TextField("Amount", text: $billAmount, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                    }
                    GridRow {
                        TextField("Receipt ID (optional)", text: $billReceiptId, prompt: Text("REC-001")).textFieldStyle(.roundedBorder)
                        TextField("Offset Acct", text: $billOffsetAccount, prompt: Text("2110")).textFieldStyle(.roundedBorder)
                        TextField("Vendor", text: $billVendorName, prompt: Text("Supplier name")).textFieldStyle(.roundedBorder)
                    }
                }
                HStack {
                    TextField("Description", text: $billDescription, prompt: Text("Bill memo or invoice reference")).textFieldStyle(.roundedBorder)
                    Button("Post Bill") {
                        let vid = billVendorId.trimmingCharacters(in: .whitespaces).isEmpty ? "V-SUPPLIER" : billVendorId
                        let vname = billVendorName.trimmingCharacters(in: .whitespaces).isEmpty ? "Primary Supplier" : billVendorName
                        model.requestSignOff(
                            BooksSignOffRequest(
                                title: "Post Vendor Bill \(billId)",
                                summary: "Record bill \(billId) for \(BooksDecimal.formatMoney(billAmount, currency: model.currency)) from \(vname).",
                                impactLines: [
                                    billReceiptId.isEmpty ? "DR \(billOffsetAccount) Expense" : "DR 2110 Receipt Clearing (matches \(billReceiptId))",
                                    "CR 2100 Accounts Payable",
                                ],
                                confirmLabel: "Sign Off & Post Bill"
                            )
                        ) { actor, _ in
                            var args: [String: JSONValue] = [
                                "bill_id": .string(billId),
                                "date": .string(billDate),
                                "vendor_id": .string(vid),
                                "vendor_name": .string(vname),
                                "printed_reference": .string(billReference.isEmpty ? billId : billReference),
                                "description": .string(billDescription.isEmpty ? "Vendor bill \(billId)" : billDescription),
                                "amount": .string(billAmount),
                            ]
                            if !billReceiptId.trimmingCharacters(in: .whitespaces).isEmpty {
                                args["receipt_id"] = .string(billReceiptId.trimmingCharacters(in: .whitespaces))
                            }
                            if !billOffsetAccount.trimmingCharacters(in: .whitespaces).isEmpty {
                                args["offset_account"] = .string(billOffsetAccount.trimmingCharacters(in: .whitespaces))
                            }
                            _ = try await model.performSignedOp("books.bills.record", arguments: args, actor: actor, successMessage: "Posted vendor bill \(billId).")
                            payBillId = billId
                            payAmount = billAmount
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.enamel)
                    .disabled(billId.isEmpty || billAmount.isEmpty)
                }

                Divider()

                Text("Pay Vendor Bill").font(.subheadline.weight(.semibold))
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                    GridRow {
                        TextField("Payment ID", text: $payId, prompt: Text("PAY-001")).textFieldStyle(.roundedBorder)
                        TextField("Bill ID", text: $payBillId, prompt: Text("BILL-001")).textFieldStyle(.roundedBorder)
                        TextField("Date", text: $payDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder)
                    }
                    GridRow {
                        TextField("Amount", text: $payAmount, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                        Picker("Pay from", selection: $payFromAccount) {
                            Text("2050 Credit Card").tag("2050")
                            Text("1100 Checking").tag("1100")
                            ForEach(model.accounts.filter { $0.active && ($0.role == "bank" || $0.role == "credit_card") && $0.code != "2050" && $0.code != "1100" }) { acct in
                                Text("\(acct.code) \(acct.name)").tag(acct.code)
                            }
                        }
                        .labelsHidden()
                        Button("Pay Bill") {
                            model.requestSignOff(
                                BooksSignOffRequest(
                                    title: "Pay Bill \(payBillId)",
                                    summary: "Pay \(BooksDecimal.formatMoney(payAmount, currency: model.currency)) toward \(payBillId) using account \(payFromAccount).",
                                    impactLines: ["DR 2100 Accounts Payable", "CR \(payFromAccount)"],
                                    confirmLabel: "Sign Off & Pay"
                                )
                            ) { actor, _ in
                                _ = try await model.performSignedOp(
                                    "books.bills.pay",
                                    arguments: [
                                        "payment_id": .string(payId),
                                        "bill_id": .string(payBillId),
                                        "date": .string(payDate),
                                        "amount": .string(payAmount),
                                        "pay_from_account": .string(payFromAccount),
                                    ],
                                    actor: actor,
                                    successMessage: "Recorded payment \(payId) on \(payBillId)."
                                )
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(Palette.enamel)
                        .disabled(payId.isEmpty || payBillId.isEmpty || payAmount.isEmpty)
                    }
                }
            }
        }
    }

    private var transferCard: some View {
        BooksCard("3. Bank & Credit Card Transfer", subtitle: "Moves money between Checking, Savings, or Credit Card without touching P&L income or expense.") {
            HStack(spacing: 8) {
                TextField("Transfer ID", text: $xferId, prompt: Text("XFER-001")).textFieldStyle(.roundedBorder).frame(width: 110)
                TextField("Date", text: $xferDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder).frame(width: 108)
                TextField("From", text: $xferFrom, prompt: Text("1100")).textFieldStyle(.roundedBorder).frame(width: 78)
                Image(systemName: "arrow.right").foregroundStyle(.secondary)
                TextField("To", text: $xferTo, prompt: Text("2050")).textFieldStyle(.roundedBorder).frame(width: 78)
                TextField("Amount", text: $xferAmount, prompt: Text("0.00")).textFieldStyle(.roundedBorder).frame(width: 96)
                TextField("Memo", text: $xferMemo, prompt: Text("Transfer memo")).textFieldStyle(.roundedBorder)
                Button("Record Transfer") {
                    model.requestSignOff(
                        BooksSignOffRequest(
                            title: "Record Transfer \(xferId)",
                            summary: "Transfer \(BooksDecimal.formatMoney(xferAmount, currency: model.currency)) from \(xferFrom) to \(xferTo).",
                            impactLines: ["DR \(xferTo) / CR \(xferFrom)", "Zero P&L income/expense effect"],
                            confirmLabel: "Sign Off & Transfer"
                        )
                    ) { actor, _ in
                        _ = try await model.performSignedOp(
                            "books.transfer.record",
                            arguments: [
                                "transfer_id": .string(xferId),
                                "date": .string(xferDate),
                                "from_account": .string(xferFrom),
                                "to_account": .string(xferTo),
                                "amount": .string(xferAmount),
                                "memo": .string(xferMemo.isEmpty ? "Account transfer" : xferMemo),
                            ],
                            actor: actor,
                            successMessage: "Recorded transfer \(xferId)."
                        )
                    }
                }
                .buttonStyle(.borderedProminent)
                .tint(Palette.enamel)
                .disabled(xferId.isEmpty || xferAmount.isEmpty)
            }
        }
    }

    private var vendorBillsTable: some View {
        BooksCard("Vendor Bills", subtitle: model.billsGlTieOut.map { "GL 2100 AP Tie-Out: \(BooksDecimal.formatMoney($0, currency: model.currency))" }) {
            if model.bills.isEmpty {
                Text("No vendor bills recorded yet.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                VStack(spacing: 0) {
                    ForEach(model.bills) { bill in
                        HStack(spacing: 12) {
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text(bill.billId).font(.callout.weight(.semibold)).monospaced()
                                    Text(bill.vendor).font(metrics.bodyFont)
                                    if let rec = bill.receiptId, !rec.isEmpty {
                                        Text("Receipt \(rec)").font(.caption.monospaced()).foregroundStyle(.secondary)
                                    } else if let ref = bill.printedReference, !ref.isEmpty, ref != bill.billId {
                                        Text("Ref \(ref)").font(.caption.monospaced()).foregroundStyle(.secondary)
                                    }
                                }
                                if !metrics.isDense {
                                    Text("Date \(bill.date)" + (bill.dueDate.map { " · Due \($0)" } ?? "") + (bill.journalEntryId.map { " · JE \($0)" } ?? ""))
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            if let attId = bill.attachmentId {
                                Button("Evidence") {
                                    Task { await model.openAttachmentEvidence(attachmentId: attId, title: "Bill \(bill.billId) Evidence") }
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                            if !BooksDecimal.isZero(bill.openAmount) {
                                Button("Select to Pay") {
                                    payBillId = bill.internalBillId
                                    payAmount = bill.openAmount
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                            VStack(alignment: .trailing, spacing: 1) {
                                Text(BooksDecimal.formatMoney(bill.total, currency: model.currency))
                                    .font(.callout.weight(.medium))
                                    .numberRole()
                                Text("Open \(BooksDecimal.formatMoney(bill.openAmount, currency: model.currency))")
                                    .font(.caption)
                                    .numberRole()
                                    .foregroundStyle(.secondary)
                            }
                            BooksStatusPill(bill.status)
                        }
                        .padding(.vertical, metrics.rowVerticalPadding)
                        Divider()
                    }
                }
            }
        }
    }
}
