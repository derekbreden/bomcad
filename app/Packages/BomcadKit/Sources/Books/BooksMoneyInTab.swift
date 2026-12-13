import Design
import Engine
import SwiftUI

/// Money In workflow: Shipments (601 COGS), Customer Invoices (illustrative or bounded US tax + PDF),
/// Test-Mode Payment Links, Customer Collections, and Processor Payouts (fees & net deposit).
struct BooksMoneyInTab: View {
    @Bindable var model: BooksModel
    @Environment(\.booksMetrics) private var metrics

    // Shipment form
    @State private var shipId = ""
    @State private var shipWoId = ""
    @State private var shipDate = ""
    @State private var shipUnits = ""

    // Customer Invoice form
    @State private var invId = ""
    @State private var invDate = ""
    @State private var invCustomerId = ""
    @State private var invCustomerName = ""
    @State private var invShipmentId = ""
    @State private var invPartId = ""
    @State private var invDescription = ""
    @State private var invQty = ""
    @State private var invUnitPrice = ""
    @State private var invTaxAmount = "0.00"
    @State private var invTaxNote = "Illustrative tax amount (not an external tax filing)"

    // Bounded US Sales Tax calculator helper (blank until entered)
    @State private var taxState = ""
    @State private var taxCity = ""
    @State private var taxPostal = ""
    @State private var taxNexus = ""

    // Customer Collection form
    @State private var colId = ""
    @State private var colInvId = ""
    @State private var colDate = ""
    @State private var colAmount = ""
    @State private var colDepositAccount = "1150"

    // Processor Payout form
    @State private var depId = ""
    @State private var depDate = ""
    @State private var depGross = ""
    @State private var depFee = ""
    @State private var depNet = ""

    var body: some View {
        VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
            kpiStrip

            ViewThatFits(in: .horizontal) {
                HStack(alignment: .top, spacing: metrics.sectionSpacing) {
                    shipAndInvoiceCard.frame(maxWidth: .infinity)
                    collectAndPayoutCard.frame(maxWidth: .infinity)
                }
                VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                    shipAndInvoiceCard
                    collectAndPayoutCard
                }
            }

            customerInvoicesTable
        }
        .onAppear {
            let today = model.asOfDate
            if shipDate.isEmpty { shipDate = today }
            if invDate.isEmpty { invDate = today }
            if colDate.isEmpty { colDate = today }
            if depDate.isEmpty { depDate = today }
        }
    }

    private var kpiStrip: some View {
        let ar = model.accountBalance("1200") ?? "0.00"
        let processor = model.accountBalance("1150") ?? "0.00"
        let taxPayable = model.accountBalance("2200") ?? "0.00"
        let sales = model.accountBalance("4000") ?? "0.00"
        return LazyVGrid(columns: [GridItem(.adaptive(minimum: 180), spacing: 12)], spacing: 12) {
            BooksKpiTile(label: "Product Sales (4000)", value: BooksDecimal.formatMoney(sales, currency: model.currency), detail: "Posted revenue")
            BooksKpiTile(label: "Receivables (1200)", value: BooksDecimal.formatMoney(ar, currency: model.currency), detail: "\(model.invoices.count) invoice(s)", tone: BooksDecimal.isZero(ar) ? .pass : .warning)
            BooksKpiTile(label: "Processor Clearing (1150)", value: BooksDecimal.formatMoney(processor, currency: model.currency), detail: "Pending payout", tone: BooksDecimal.isZero(processor) ? .pass : .warning)
            BooksKpiTile(label: "Sales Tax Payable (2200)", value: BooksDecimal.formatMoney(taxPayable, currency: model.currency), detail: "Collected liability")
        }
    }

    private var shipAndInvoiceCard: some View {
        BooksCard("1. Ship Finished Units & Invoice Customer", subtitle: "601 delivery posts exact FIFO COGS; invoice books AR (1200), Revenue (4000), and explicit Tax Payable (2200).") {
            VStack(alignment: .leading, spacing: 12) {
                Text("Record Shipment (601 Delivery)").font(.subheadline.weight(.semibold))
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                    GridRow {
                        TextField("Shipment ID", text: $shipId, prompt: Text("SHIP-001")).textFieldStyle(.roundedBorder)
                        TextField("Work Order", text: $shipWoId, prompt: Text("WO-001")).textFieldStyle(.roundedBorder)
                        TextField("Date", text: $shipDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder)
                        TextField("Units", text: $shipUnits, prompt: Text("Qty")).textFieldStyle(.roundedBorder)
                    }
                }
                HStack {
                    Spacer()
                    Button("Record Shipment") {
                        model.requestSignOff(
                            BooksSignOffRequest(
                                title: "Ship \(shipUnits) Unit(s) from \(shipWoId)",
                                summary: "Post 601 customer delivery \(shipId) from serialized work order \(shipWoId).",
                                impactLines: ["Removes \(shipUnits) serialized unit(s) from FG stock", "DR 5000 COGS / CR 1320 Finished Goods"],
                                confirmLabel: "Sign Off & Ship"
                            )
                        ) { actor, _ in
                            _ = try await model.performSignedOp(
                                "books.shipments.record",
                                arguments: [
                                    "shipment_id": .string(shipId),
                                    "work_order_id": .string(shipWoId),
                                    "date": .string(shipDate),
                                    "units": .string(shipUnits),
                                ],
                                actor: actor,
                                successMessage: "Recorded shipment \(shipId)."
                            )
                            invShipmentId = shipId
                            invQty = shipUnits
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.enamel)
                    .disabled(shipId.isEmpty || shipWoId.isEmpty || shipUnits.isEmpty)
                }

                Divider()

                Text("Create Customer Invoice").font(.subheadline.weight(.semibold))
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                    GridRow {
                        TextField("Invoice ID", text: $invId, prompt: Text("INV-001")).textFieldStyle(.roundedBorder)
                        TextField("Date", text: $invDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder)
                        TextField("Shipment ID", text: $invShipmentId, prompt: Text("Optional")).textFieldStyle(.roundedBorder)
                    }
                    GridRow {
                        TextField("Customer", text: $invCustomerName, prompt: Text("Customer name")).textFieldStyle(.roundedBorder)
                        TextField("Qty", text: $invQty, prompt: Text("Qty")).textFieldStyle(.roundedBorder)
                        TextField("Unit Price", text: $invUnitPrice, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                    }
                    GridRow {
                        TextField("Part ID", text: $invPartId, prompt: Text("PART-ID")).textFieldStyle(.roundedBorder)
                        TextField("Explicit Tax", text: $invTaxAmount, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                        TextField("Tax Note", text: $invTaxNote).textFieldStyle(.roundedBorder)
                    }
                }

                // Optional bounded US sales tax calculator
                HStack(spacing: 6) {
                    Text("US Tax Quote:").font(.caption).foregroundStyle(.secondary)
                    TextField("State", text: $taxState, prompt: Text("ST")).textFieldStyle(.roundedBorder).frame(width: 48)
                    TextField("City", text: $taxCity, prompt: Text("City")).textFieldStyle(.roundedBorder).frame(width: 84)
                    TextField("ZIP", text: $taxPostal, prompt: Text("ZIP")).textFieldStyle(.roundedBorder).frame(width: 66)
                    Button("Quote Local Table") {
                        Task {
                            let qty = BooksDecimal.parse(invQty) ?? 0
                            let price = BooksDecimal.parse(invUnitPrice) ?? 0
                            let sub = "\(qty * price)"
                            let nexusList = taxNexus.trimmingCharacters(in: .whitespaces).isEmpty
                                ? [taxState.trimmingCharacters(in: .whitespaces)]
                                : taxNexus.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }
                            do {
                                let q = try await model.calculateBoundedUsTax(
                                    date: invDate.isEmpty ? model.asOfDate : invDate,
                                    state: taxState,
                                    city: taxCity,
                                    postalCode: taxPostal,
                                    subtotal: sub,
                                    nexusStates: nexusList.filter { !$0.isEmpty }
                                )
                                if q.supported {
                                    invTaxAmount = q.taxTotal
                                    invTaxNote = "\(q.jurisdiction) (\(q.rateSource); \(q.filingStatus))"
                                } else {
                                    model.errorBanner = q.exemptOrUnsupportedReason ?? "Unsupported jurisdiction: \(q.jurisdiction)"
                                }
                            } catch {
                                model.errorBanner = EngineError(error).description
                            }
                        }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(invQty.isEmpty || invUnitPrice.isEmpty || taxState.trimmingCharacters(in: .whitespaces).isEmpty)
                    Spacer()
                    Button("Post Customer Invoice") {
                        let cid = invCustomerId.trimmingCharacters(in: .whitespaces).isEmpty ? "C-CUSTOMER" : invCustomerId
                        let cname = invCustomerName.trimmingCharacters(in: .whitespaces).isEmpty ? "Customer" : invCustomerName
                        model.requestSignOff(
                            BooksSignOffRequest(
                                title: "Post Customer Invoice \(invId)",
                                summary: "Bill \(cname) for \(invQty) × \(BooksDecimal.formatMoney(invUnitPrice, currency: model.currency)) plus \(BooksDecimal.formatMoney(invTaxAmount, currency: model.currency)) tax.",
                                impactLines: [
                                    "DR 1200 Accounts Receivable",
                                    "CR 4000 Product Revenue + CR 2200 Sales Tax Payable",
                                    "Tax note: \(invTaxNote)",
                                ],
                                confirmLabel: "Sign Off & Invoice"
                            )
                        ) { actor, _ in
                            var args: [String: JSONValue] = [
                                "invoice_id": .string(invId),
                                "date": .string(invDate),
                                "customer_id": .string(cid),
                                "customer_name": .string(cname),
                                "lines": .array([
                                    .object([
                                        "part_id": .string(invPartId),
                                        "description": .string(invDescription.isEmpty ? "Hardware delivery \(invPartId)" : invDescription),
                                        "quantity": .string(invQty),
                                        "unit_price": .string(invUnitPrice),
                                        "is_service": .bool(false),
                                    ])
                                ]),
                                "tax_amount": .string(invTaxAmount),
                                "tax_note": .string(invTaxNote),
                            ]
                            if !invShipmentId.trimmingCharacters(in: .whitespaces).isEmpty {
                                args["shipment_id"] = .string(invShipmentId.trimmingCharacters(in: .whitespaces))
                            }
                            _ = try await model.performSignedOp("books.invoices.create", arguments: args, actor: actor, successMessage: "Posted customer invoice \(invId).")
                            colInvId = invId
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.enamel)
                    .disabled(invId.isEmpty || invQty.isEmpty || invUnitPrice.isEmpty)
                }
            }
        }
    }

    private var collectAndPayoutCard: some View {
        BooksCard("2. Collect Payment & Settle Payout", subtitle: "Collect directly to Checking (1100) or via Processor Clearing (1150), then settle payout net of fees.") {
            VStack(alignment: .leading, spacing: 12) {
                Text("Record Customer Collection").font(.subheadline.weight(.semibold))
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                    GridRow {
                        TextField("Payment ID", text: $colId, prompt: Text("PAY-001")).textFieldStyle(.roundedBorder)
                        TextField("Invoice ID", text: $colInvId, prompt: Text("INV-001")).textFieldStyle(.roundedBorder)
                        TextField("Date", text: $colDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder)
                    }
                    GridRow {
                        TextField("Gross Amount", text: $colAmount, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                        Picker("Deposit to", selection: $colDepositAccount) {
                            Text("1150 Processor Clearing").tag("1150")
                            Text("1100 Checking Direct").tag("1100")
                        }
                        .labelsHidden()
                        Button("Record Collection") {
                            model.requestSignOff(
                                BooksSignOffRequest(
                                    title: "Record Customer Payment \(colId)",
                                    summary: "Collect \(BooksDecimal.formatMoney(colAmount, currency: model.currency)) on \(colInvId) into \(colDepositAccount).",
                                    impactLines: ["DR \(colDepositAccount)", "CR 1200 Accounts Receivable"],
                                    confirmLabel: "Sign Off & Collect"
                                )
                            ) { actor, _ in
                                _ = try await model.performSignedOp(
                                    "books.payments.collect",
                                    arguments: [
                                        "payment_id": .string(colId),
                                        "invoice_id": .string(colInvId),
                                        "date": .string(colDate),
                                        "amount": .string(colAmount),
                                        "deposit_account": .string(colDepositAccount),
                                    ],
                                    actor: actor,
                                    successMessage: "Recorded customer collection \(colId)."
                                )
                                depGross = colAmount
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(Palette.enamel)
                        .disabled(colId.isEmpty || colInvId.isEmpty || colAmount.isEmpty)
                    }
                }

                Divider()

                Text("Record Processor Payout").font(.subheadline.weight(.semibold))
                Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 6) {
                    GridRow {
                        TextField("Payout ID", text: $depId, prompt: Text("DEP-001")).textFieldStyle(.roundedBorder)
                        TextField("Date", text: $depDate, prompt: Text("YYYY-MM-DD")).textFieldStyle(.roundedBorder)
                        TextField("Gross", text: $depGross, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                    }
                    GridRow {
                        TextField("Processor Fee", text: $depFee, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                        TextField("Net Deposit", text: $depNet, prompt: Text("0.00")).textFieldStyle(.roundedBorder)
                        Button("Settle Payout") {
                            model.requestSignOff(
                                BooksSignOffRequest(
                                    title: "Settle Processor Payout \(depId)",
                                    summary: "Deposit \(BooksDecimal.formatMoney(depNet, currency: model.currency)) to Checking with \(BooksDecimal.formatMoney(depFee, currency: model.currency)) processing fee.",
                                    impactLines: [
                                        "DR 1100 Checking \(BooksDecimal.formatMoney(depNet, currency: model.currency))",
                                        "DR 6200 Processor Fees \(BooksDecimal.formatMoney(depFee, currency: model.currency))",
                                        "CR 1150 Processor Clearing \(BooksDecimal.formatMoney(depGross, currency: model.currency))",
                                    ],
                                    confirmLabel: "Sign Off & Settle"
                                )
                            ) { actor, _ in
                                _ = try await model.performSignedOp(
                                    "books.payments.payout",
                                    arguments: [
                                        "payout_id": .string(depId),
                                        "date": .string(depDate),
                                        "gross_collected": .string(depGross),
                                        "fee_amount": .string(depFee),
                                        "net_deposit": .string(depNet),
                                    ],
                                    actor: actor,
                                    successMessage: "Settled processor payout \(depId)."
                                )
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(Palette.enamel)
                        .disabled(depId.isEmpty || depGross.isEmpty || depFee.isEmpty || depNet.isEmpty)
                    }
                }
            }
        }
    }

    private var customerInvoicesTable: some View {
        BooksCard("Customer Invoices", subtitle: model.invoicesGlTieOut.map { "GL 1200 AR Tie-Out: \(BooksDecimal.formatMoney($0, currency: model.currency))" }) {
            if model.invoices.isEmpty {
                Text("No customer invoices recorded yet.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                VStack(spacing: 0) {
                    ForEach(model.invoices) { inv in
                        HStack(spacing: 12) {
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text(inv.invoiceId).font(.callout.weight(.semibold)).monospaced()
                                    Text(inv.customer).font(metrics.bodyFont)
                                    if let ship = inv.shipmentId {
                                        Text("Shipment \(ship)").font(.caption.monospaced()).foregroundStyle(.secondary)
                                    }
                                    if let link = inv.paymentLinkUrl {
                                        Text("Sandbox Link: \(link)")
                                            .font(.caption.monospaced())
                                            .foregroundStyle(Palette.marine)
                                            .lineLimit(1)
                                    }
                                }
                                if !metrics.isDense {
                                    Text("Subtotal \(BooksDecimal.formatMoney(inv.subtotal, currency: model.currency)) + Tax \(BooksDecimal.formatMoney(inv.tax, currency: model.currency))" + (inv.taxNote.map { " · \($0)" } ?? ""))
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            if !BooksDecimal.isZero(inv.openAmount) {
                                Button("Select to Collect") {
                                    colInvId = inv.invoiceId
                                    colAmount = inv.openAmount
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                            if inv.paymentLinkUrl == nil && !BooksDecimal.isZero(inv.openAmount) {
                                Button("Test Link") {
                                    model.requestSignOff(
                                        BooksSignOffRequest(
                                            title: "Create Test Payment Link for \(inv.invoiceId)",
                                            summary: "Generate a sandbox-only payment link record (no live funds moved).",
                                            confirmLabel: "Sign Off & Create Test Link"
                                        )
                                    ) { actor, _ in
                                        _ = try await model.performSignedOp(
                                            "books.payments.link",
                                            arguments: ["invoice_id": .string(inv.invoiceId)],
                                            actor: actor,
                                            successMessage: "Created sandbox payment link for \(inv.invoiceId)."
                                        )
                                    }
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                            Button("View PDF") {
                                Task { await model.openInvoicePDFEvidence(invoiceId: inv.invoiceId) }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            VStack(alignment: .trailing, spacing: 1) {
                                Text(BooksDecimal.formatMoney(inv.total, currency: model.currency))
                                    .font(.callout.weight(.medium))
                                    .numberRole()
                                Text("Open \(BooksDecimal.formatMoney(inv.openAmount, currency: model.currency))")
                                    .font(.caption)
                                    .numberRole()
                                    .foregroundStyle(.secondary)
                            }
                            BooksStatusPill(inv.status)
                        }
                        .padding(.vertical, metrics.rowVerticalPadding)
                        Divider()
                    }
                }
            }
        }
    }
}
