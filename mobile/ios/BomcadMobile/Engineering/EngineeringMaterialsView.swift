import SwiftUI
import BomcadMobileCore

/// Native Engineering Materials / Build Planner backed by `GET /api/engineering/materials`.
struct EngineeringMaterialsView: View {
    @Environment(AppSession.self) private var session

    var onOpenPart: (String) -> Void

    @State private var plan: EngineeringMaterialsPlan?
    @State private var isLoading = false
    @State private var errorMessage: String?
    @State private var showStockMode = false
    @State private var shortagesOnly = false
    @State private var searchText = ""

    private static let groupOrder = ["Make", "Buy", "Assemblies", "Tools", "Other"]

    private var assemblies: [EngineeringPart] {
        session.engineeringManifest?.plannableAssemblies ?? []
    }

    private var activeAssembly: EngineeringPart? {
        if let id = session.selectedPartID,
           let matched = assemblies.first(where: { $0.id == id })
        {
            return matched
        }
        return assemblies.first
    }

    private var filteredRows: [EngineeringMaterialRow] {
        guard let plan else { return [] }
        let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return plan.rows.filter { row in
            if showStockMode && shortagesOnly && (row.shortage ?? 0) <= 0 {
                return false
            }
            guard !query.isEmpty else { return true }
            return row.part.lowercased().contains(query)
                || row.name.lowercased().contains(query)
                || row.groupTitle.lowercased().contains(query)
                || (row.supplier?.lowercased().contains(query) ?? false)
        }
    }

    var body: some View {
        @Bindable var bindableSession = session

        Group {
            if session.isLoadingEngineering && session.engineeringManifest == nil {
                ProgressView("Loading Project…")
            } else if let error = session.engineeringError, session.engineeringManifest == nil {
                ContentUnavailableView(
                    error.isPermissionDenied ? "Engineering Access Restricted" : "Project Unavailable",
                    systemImage: error.isPermissionDenied ? "lock.shield" : "exclamationmark.triangle",
                    description: Text(error.localizedDescription)
                )
            } else if assemblies.isEmpty {
                ContentUnavailableView(
                    "No Assemblies to Plan",
                    systemImage: "list.bullet.rectangle",
                    description: Text("Add a bill of materials to a catalog part to calculate build quantities, costs, and stock coverage.")
                )
            } else {
                List {
                    buildControlsSection(bindableSession: $bindableSession)

                    if isLoading && plan == nil {
                        Section {
                            HStack {
                                Spacer()
                                ProgressView("Calculating materials…")
                                Spacer()
                            }
                        }
                    } else if let errorMessage {
                        Section {
                            Label(errorMessage, systemImage: "exclamationmark.triangle")
                                .foregroundStyle(.red)
                            Button("Try Again") {
                                Task { await loadPlan() }
                            }
                        }
                    } else if let plan {
                        summarySection(plan)
                        modeControlsSection(plan)
                        groupedRowsSections(plan)
                    }
                }
                .listStyle(.insetGrouped)
            }
        }
        .searchable(text: $searchText, prompt: "Find material, part ID, or supplier")
        .refreshable {
            await loadPlan()
        }
        .task(id: "\(activeAssembly?.id ?? "")-\(session.materialsBuildQuantity)") {
            if session.engineeringManifest == nil {
                await session.refreshEngineering()
            }
            await loadPlan()
        }
    }

    @ViewBuilder
    private func buildControlsSection(bindableSession: Bindable<AppSession>) -> some View {
        Section("Build Plan") {
            Picker("Assembly", selection: Binding(
                get: { activeAssembly?.id ?? "" },
                set: { newID in
                    session.selectedPartID = newID
                }
            )) {
                ForEach(assemblies) { assembly in
                    Text("\(assembly.displayName) · \(assembly.id)").tag(assembly.id)
                }
            }

            Stepper(
                value: bindableSession.materialsBuildQuantity,
                in: 1...1_000_000
            ) {
                HStack {
                    Text("Build quantity")
                    Spacer()
                    Text(session.materialsBuildQuantity.formatted())
                        .font(.body.monospacedDigit().weight(.semibold))
                }
            }

            if let plan {
                HStack(spacing: 10) {
                    Button {
                        session.exportMaterialsCSV(plan: plan)
                    } label: {
                        Label("Export CSV to Files", systemImage: "arrow.down.doc")
                            .font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Button {
                        session.openEngineering(
                            section: .materials,
                            partID: activeAssembly?.id,
                            preferWebFallback: true
                        )
                    } label: {
                        Label("Web View", systemImage: "globe")
                            .font(.caption.weight(.medium))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }
        }
    }

    @ViewBuilder
    private func summarySection(_ plan: EngineeringMaterialsPlan) -> some View {
        let known = plan.cost ?? plan.knownCost
        let costTitle = plan.cost != nil ? "Material Cost" : "Priced Materials"
        let buildableText: String = {
            guard let b = plan.buildable else { return "Unknown" }
            let suffix = b == 1_000_000 ? "+" : ""
            return "\(b.formatted())\(suffix) \(b == 1 ? "build" : "builds")"
        }()

        Section("Summary") {
            HStack {
                VStack(alignment: .leading, spacing: 4) {
                    Text(costTitle)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                    Text(known.map { formatMoney($0, currency: plan.currency) } ?? "Unknown")
                        .font(.title3.monospacedDigit().weight(.bold))
                    Text(plan.unpriced > 0 ? "\(plan.unpriced) unpriced · Excludes labor" : "Excludes labor")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Divider()
                Spacer()
                VStack(alignment: .leading, spacing: 4) {
                    Text("Stock Covers")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                    Text(buildableText)
                        .font(.title3.monospacedDigit().weight(.bold))
                    Text(stockFootnote(plan))
                        .font(.caption2)
                        .foregroundStyle(plan.shortageCount > 0 ? .orange : .secondary)
                }
            }
            .padding(.vertical, 4)
        }
    }

    @ViewBuilder
    private func modeControlsSection(_ plan: EngineeringMaterialsPlan) -> some View {
        if plan.hasStockData {
            Section {
                Picker("View", selection: $showStockMode) {
                    Text("Parts & Cost").tag(false)
                    Text("Stock & Shortages").tag(true)
                }
                .pickerStyle(.segmented)

                if showStockMode {
                    Toggle("Shortages only (\(plan.shortageCount))", isOn: $shortagesOnly)
                        .tint(BomcadTheme.accent)
                }
            }
        }
    }

    @ViewBuilder
    private func groupedRowsSections(_ plan: EngineeringMaterialsPlan) -> some View {
        let rows = filteredRows
        if rows.isEmpty {
            Section {
                ContentUnavailableView(
                    searchText.isEmpty ? "No Recorded Shortages" : "No Matching Materials",
                    systemImage: "checkmark.circle"
                )
            }
        } else {
            ForEach(Self.groupOrder, id: \.self) { group in
                let groupRows = rows.filter { $0.groupTitle == group }
                if !groupRows.isEmpty {
                    Section("\(group) (\(groupRows.count))") {
                        ForEach(groupRows) { row in
                            Button {
                                onOpenPart(row.part)
                            } label: {
                                materialRowView(row, plan: plan)
                            }
                            .tint(.primary)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func materialRowView(_ row: EngineeringMaterialRow, plan: EngineeringMaterialsPlan) -> some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                Text(row.name.isEmpty ? row.part : row.name)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.primary)
                HStack(spacing: 6) {
                    Text(row.part)
                        .font(.caption.monospaced())
                    if let supplier = row.supplier, !supplier.isEmpty {
                        Text("· \(supplier)")
                            .font(.caption)
                    }
                    if let lead = row.leadDays {
                        Text("· \(Int(lead))d")
                            .font(.caption.monospacedDigit())
                    }
                }
                .foregroundStyle(.secondary)
            }

            Spacer()

            VStack(alignment: .trailing, spacing: 3) {
                if showStockMode {
                    Text("Need \(formatQty(row.netNeed, unit: row.unit))")
                        .font(.caption.monospacedDigit().weight(.medium))
                    if let avail = row.available {
                        Text("Avail \(formatQty(avail, unit: row.unit))\(row.estimated ? " (est.)" : "")")
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.secondary)
                    } else {
                        Text("Balance unknown")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    if let short = row.shortage, short > 0 {
                        Text("Short \(formatQty(short, unit: row.unit))")
                            .font(.caption2.monospacedDigit().weight(.semibold))
                            .foregroundStyle(.orange)
                    }
                } else {
                    Text(formatQty(row.need, unit: row.unit))
                        .font(.subheadline.monospacedDigit().weight(.semibold))
                    if let cost = row.cost {
                        Text(formatMoney(cost, currency: plan.currency))
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.secondary)
                    } else if !row.assembly {
                        Text("Unpriced")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .padding(.vertical, 2)
    }

    private func loadPlan() async {
        guard let client = session.apiClient, let assembly = activeAssembly else { return }
        isLoading = true
        errorMessage = nil
        defer { isLoading = false }

        do {
            let fetched = try await client.fetchEngineeringMaterials(
                part: assembly.id,
                quantity: session.materialsBuildQuantity
            )
            plan = fetched
            if !fetched.hasStockData {
                showStockMode = false
            }
        } catch {
            errorMessage = error.localizedDescription
            plan = nil
        }
    }

    private func stockFootnote(_ plan: EngineeringMaterialsPlan) -> String {
        var parts: [String] = []
        if plan.shortageCount > 0 {
            parts.append("\(plan.shortageCount) short")
        }
        if plan.unknownBalanceCount > 0 {
            parts.append("\(plan.unknownBalanceCount) unknown")
        }
        if parts.isEmpty {
            return plan.buildable == nil ? "No balances recorded" : "On hand after reservations"
        }
        return parts.joined(separator: " · ")
    }

    private func formatQty(_ amount: Double, unit: String?) -> String {
        let num = amount == floor(amount) ? String(format: "%.0f", amount) : String(format: "%.2f", amount)
        guard let unit, !unit.isEmpty, unit != "ea" else { return num }
        return "\(num) \(unit)"
    }

    private func formatMoney(_ amount: Double, currency: String?) -> String {
        let formatter = NumberFormatter()
        if let currency, currency.count == 3 {
            formatter.numberStyle = .currency
            formatter.currencyCode = currency
        } else {
            formatter.numberStyle = .decimal
            formatter.minimumFractionDigits = 2
            formatter.maximumFractionDigits = 2
        }
        return formatter.string(from: NSNumber(value: amount)) ?? String(format: "%.2f", amount)
    }
}
