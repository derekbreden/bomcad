import SwiftUI

// MARK: - Build Place View ("What can we build?")

public struct BuildView: View {
    @Environment(AppStore.self) private var envStore: AppStore?
    private let injectedStore: AppStore?
    public var initialMaterialId: String?

    @State private var isPartPickerPresented: Bool = false
    @State private var partPickerSearch: String = ""
    @State private var partPickerOnlyManufactured: Bool = true
    @State private var resourceSortMode: ResourceSortMode = .shortFirst

    // Sheets
    @State private var activeSheet: BuildStockSheetKind?

    public enum ResourceSortMode: String, CaseIterable, Identifiable {
        case shortFirst = "Short First"
        case name = "Name"
        case needed = "Highest Need"

        public var id: String { rawValue }
    }

    private enum BuildStockSheetKind: Identifiable {
        case completion
        case receipt(prefillResourceId: String?, prefillName: String?, prefillQty: Double?)
        case count(prefillResourceId: String?, prefillName: String?)

        var id: String {
            switch self {
            case .completion: return "completion"
            case .receipt(let r, _, _): return "receipt:\(r ?? "")"
            case .count(let r, _): return "count:\(r ?? "")"
            }
        }
    }

    public init(store: AppStore? = nil, initialMaterialId: String? = nil) {
        self.injectedStore = store
        self.initialMaterialId = initialMaterialId
    }

    private var store: AppStore {
        guard let resolved = injectedStore ?? envStore else {
            preconditionFailure("BuildView requires AppStore in environment or initializer.")
        }
        return resolved
    }

    private var plan: BuildPlanResponse { store.buildPlan }

    private var activeFinishNormalized: String {
        let f = (store.buildFinish.isEmpty ? plan.finish : store.buildFinish)
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
        return f == "black" ? "black" : "white"
    }

    private var selectedMaterial: MaterialItem? {
        let targetId = store.buildMaterialId.isEmpty ? plan.materialId : store.buildMaterialId
        return store.material(id: targetId)
    }

    private var sortedResources: [BuildResourceRow] {
        let rows = plan.resourcesRequired
        switch resourceSortMode {
        case .shortFirst:
            return rows.sorted { lhs, rhs in
                let lp = statusPriority(lhs.status)
                let rp = statusPriority(rhs.status)
                if lp != rp { return lp < rp }
                return (lhs.short ?? 0) > (rhs.short ?? 0)
            }
        case .name:
            return rows.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        case .needed:
            return rows.sorted { $0.needed > $1.needed }
        }
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                plannerBar
                statusBannerCard

                if !plan.gaps.isEmpty {
                    gapsWarningCard
                }

                // Responsive two-table layout (side-by-side on wide windows, stacked cleanly on narrow)
                ViewThatFits(in: .horizontal) {
                    HStack(alignment: .top, spacing: 18) {
                        materialsTableCard
                            .frame(minWidth: 420, maxWidth: .infinity)
                        resourcesTableCard
                            .frame(minWidth: 500, maxWidth: .infinity)
                    }

                    VStack(alignment: .leading, spacing: 18) {
                        materialsTableCard
                        resourcesTableCard
                    }
                }
            }
            .padding(24)
            .frame(maxWidth: 1380, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .center)
        }
        .background(BomcadTheme.windowBg)
        .onAppear {
            if let initialMaterialId, !initialMaterialId.isEmpty, initialMaterialId != store.buildMaterialId {
                store.refreshBuild(materialId: initialMaterialId, quantity: store.buildQuantity, finish: nil)
            } else if plan.materialId.isEmpty && !store.buildMaterialId.isEmpty {
                store.refreshBuild(materialId: store.buildMaterialId, quantity: store.buildQuantity, finish: nil)
            }
        }
        .sheet(item: $activeSheet) { sheetKind in
            switch sheetKind {
            case .completion:
                RecordFinishedBuildSheet(plan: plan, store: store)
            case .receipt(let prefillId, let prefillName, let prefillQty):
                StockEventAdjustmentSheet(
                    mode: .receipt,
                    store: store,
                    plan: plan,
                    prefillResourceId: prefillId,
                    prefillResourceName: prefillName,
                    prefillQuantity: prefillQty
                )
            case .count(let prefillId, let prefillName):
                StockEventAdjustmentSheet(
                    mode: .count,
                    store: store,
                    plan: plan,
                    prefillResourceId: prefillId,
                    prefillResourceName: prefillName,
                    prefillQuantity: nil
                )
            }
        }
    }

    // MARK: - Top Planner Bar

    private var plannerBar: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .center, spacing: 12) {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Build — What can we build?")
                        .font(BomcadTheme.display(22, weight: .bold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                    Text("Check shelf coverage, sub-assemblies to make, and record shop floor completions.")
                        .font(BomcadTheme.body(12.5))
                        .foregroundStyle(BomcadTheme.textTertiary)
                }

                Spacer()

                maxBuildablePill
            }

            HStack(spacing: 12) {
                // Searchable Part / Assembly Picker
                Button {
                    isPartPickerPresented = true
                } label: {
                    HStack(spacing: 10) {
                        Image(systemName: "shippingbox.fill")
                            .font(.system(size: 13))
                            .foregroundStyle(BomcadTheme.accent)

                        VStack(alignment: .leading, spacing: 1) {
                            Text(selectedMaterial?.displayName ?? (plan.materialName.isEmpty ? "Select part or assembly…" : plan.materialName))
                                .font(BomcadTheme.body(13, weight: .semibold))
                                .foregroundStyle(BomcadTheme.textPrimary)
                                .lineLimit(1)

                            HStack(spacing: 6) {
                                Text(selectedMaterial?.id ?? plan.materialId)
                                    .font(BomcadTheme.mono(10.5, weight: .medium))
                                    .foregroundStyle(BomcadTheme.textTertiary)
                                if let acq = selectedMaterial?.acquisitionLabel {
                                    Text("· \(acq)")
                                        .font(BomcadTheme.body(10.5))
                                        .foregroundStyle(BomcadTheme.textTertiary)
                                }
                            }
                        }

                        Spacer(minLength: 10)

                        Image(systemName: "chevron.up.chevron.down")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(BomcadTheme.textSecondary)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .frame(minWidth: 290, maxWidth: 420)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(BomcadTheme.windowBg)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1)
                    )
                }
                .buttonStyle(.plain)
                .popover(isPresented: $isPartPickerPresented, arrowEdge: .bottom) {
                    partPickerPopover
                }

                // Quantity Stepper (1..100)
                HStack(spacing: 6) {
                    Text("QTY")
                        .font(BomcadTheme.mono(10, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)

                    Button {
                        let next = max(1, store.buildQuantity - 1)
                        store.refreshBuild(materialId: nil, quantity: next, finish: nil)
                    } label: {
                        Image(systemName: "minus")
                    }
                    .buttonStyle(GlassChipButtonStyle(compact: true))
                    .disabled(store.buildQuantity <= 1)

                    Text("\(store.buildQuantity)")
                        .font(BomcadTheme.mono(14, weight: .bold))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .frame(minWidth: 34)

                    Button {
                        let next = min(100, store.buildQuantity + 1)
                        store.refreshBuild(materialId: nil, quantity: next, finish: nil)
                    } label: {
                        Image(systemName: "plus")
                    }
                    .buttonStyle(GlassChipButtonStyle(compact: true))
                    .disabled(store.buildQuantity >= 100)

                    HStack(spacing: 3) {
                        ForEach([1, 5, 10], id: \.self) { preset in
                            Button("\(preset)×") {
                                store.refreshBuild(materialId: nil, quantity: preset, finish: nil)
                            }
                            .buttonStyle(GlassChipButtonStyle(isSelected: store.buildQuantity == preset, compact: true))
                        }
                    }
                    .padding(.leading, 4)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.windowBg)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )

                // Finish Toggle (White / Black)
                HStack(spacing: 4) {
                    finishToggleButton(label: "White", value: "white", swatch: Color(hex: 0xECEFF1))
                    finishToggleButton(label: "Black", value: "black", swatch: Color(hex: 0x222629))
                }
                .padding(3)
                .background(
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .fill(BomcadTheme.tabBarWell)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )

                Spacer()
            }
        }
        .padding(18)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.sidebarBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func finishToggleButton(label: String, value: String, swatch: Color) -> some View {
        Button {
            store.refreshBuild(materialId: nil, quantity: nil, finish: value)
        } label: {
            HStack(spacing: 5) {
                Circle()
                    .fill(swatch)
                    .frame(width: 9.5, height: 9.5)
                    .overlay(Circle().strokeBorder(Color.white.opacity(0.35), lineWidth: 0.8))
                Text(label)
            }
        }
        .buttonStyle(GlassChipButtonStyle(isSelected: activeFinishNormalized == value, compact: true))
    }

    private var maxBuildablePill: some View {
        let maxCount = plan.maxBuildable
        let tint: Color = {
            guard let maxCount else { return BomcadTheme.textSecondary }
            if maxCount >= store.buildQuantity { return BomcadTheme.okGreen }
            if maxCount > 0 { return BomcadTheme.warnAmber }
            return BomcadTheme.accent
        }()

        return HStack(spacing: 7) {
            Image(systemName: "tray.full.fill")
                .font(.system(size: 12))
                .foregroundStyle(tint)
            Text("Max buildable on shelf:")
                .font(BomcadTheme.body(12))
                .foregroundStyle(BomcadTheme.textSecondary)
            Text(maxCount.map { "\($0)" } ?? "Unknown")
                .font(BomcadTheme.mono(13, weight: .bold))
                .monospacedDigit()
                .foregroundStyle(tint)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .fill(tint.opacity(0.12))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .strokeBorder(tint.opacity(0.32), lineWidth: 1)
        )
    }

    // MARK: - Searchable Part / Assembly Popover

    private var partPickerPopover: some View {
        let q = partPickerSearch.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let filtered = store.parts.filter { mat in
            if partPickerOnlyManufactured {
                let isManufactured = mat.acquisitionGroup == "assembly"
                    || mat.acquisitionGroup == "print_plate"
                    || mat.acquisitionGroup == "made_to_order"
                    || !mat.bomItems.isEmpty
                    || mat.kind.lowercased() != "purchased"
                if !isManufactured { return false }
            }
            guard !q.isEmpty else { return true }
            return mat.id.lowercased().contains(q)
                || mat.displayName.lowercased().contains(q)
                || mat.description.lowercased().contains(q)
                || mat.acquisitionLabel.lowercased().contains(q)
        }

        return VStack(spacing: 0) {
            VStack(spacing: 10) {
                HStack(spacing: 8) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 12))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    TextField("Search part or assembly…", text: $partPickerSearch)
                        .textFieldStyle(.plain)
                        .font(BomcadTheme.body(13))
                        .foregroundStyle(BomcadTheme.textPrimary)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .background(
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .fill(BomcadTheme.windowBg)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )

                HStack(spacing: 6) {
                    Button("Manufactured & Assemblies") {
                        partPickerOnlyManufactured = true
                    }
                    .buttonStyle(GlassChipButtonStyle(isSelected: partPickerOnlyManufactured, compact: true))

                    Button("All Parts (\(store.parts.count))") {
                        partPickerOnlyManufactured = false
                    }
                    .buttonStyle(GlassChipButtonStyle(isSelected: !partPickerOnlyManufactured, compact: true))
                    Spacer()
                }
            }
            .padding(12)

            Rectangle().fill(BomcadTheme.hairline).frame(height: 1)

            ScrollView {
                LazyVStack(spacing: 2) {
                    ForEach(filtered) { mat in
                        let isSelected = mat.id == (store.buildMaterialId.isEmpty ? plan.materialId : store.buildMaterialId)
                        Button {
                            store.refreshBuild(materialId: mat.id, quantity: store.buildQuantity, finish: nil)
                            isPartPickerPresented = false
                        } label: {
                            HStack(spacing: 8) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(mat.displayName)
                                        .font(BomcadTheme.body(12.5, weight: isSelected ? .semibold : .medium))
                                        .foregroundStyle(BomcadTheme.textPrimary)
                                        .lineLimit(1)
                                    Text("\(mat.id) · \(mat.acquisitionLabel)")
                                        .font(BomcadTheme.mono(10.5))
                                        .foregroundStyle(BomcadTheme.textTertiary)
                                }
                                Spacer()
                                if isSelected {
                                    Image(systemName: "checkmark")
                                        .font(.system(size: 11, weight: .bold))
                                        .foregroundStyle(BomcadTheme.accent)
                                }
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 8)
                            .background(
                                RoundedRectangle(cornerRadius: 6, style: .continuous)
                                    .fill(isSelected ? BomcadTheme.accent.opacity(0.16) : Color.clear)
                            )
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(6)
            }
            .frame(height: 320)
        }
        .frame(width: 400)
        .background(BomcadTheme.sidebarBg)
    }

    // MARK: - Prominent Status Banner & Actions

    private var statusBannerCard: some View {
        let presentation = statusPresentation(for: plan.status)

        return HStack(alignment: .center, spacing: 18) {
            RoundedRectangle(cornerRadius: 2, style: .continuous)
                .fill(presentation.color)
                .frame(width: 4)
                .padding(.vertical, 2)

            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 10) {
                    Image(systemName: presentation.icon)
                        .font(.system(size: 17, weight: .semibold))
                        .foregroundStyle(presentation.color)

                    Text(presentation.headline)
                        .font(BomcadTheme.display(17, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)

                    MonospaceBadge(
                        "\(plan.quantity)× \(plan.materialId)",
                        tint: presentation.color,
                        fontSize: 11
                    )
                }

                if !plan.stockSummary.isEmpty {
                    Text(plan.stockSummary)
                        .font(BomcadTheme.body(12.5))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }

                HStack(spacing: 14) {
                    workChip(
                        icon: "wrench.and.screwdriver",
                        label: "Attended labor",
                        value: "\(Int(plan.attendedMinutes.rounded())) min (\(formatDuration(plan.attendedMinutes * 60.0)))"
                    )
                    workChip(
                        icon: "printer",
                        label: "Print time",
                        value: String(format: "%.1f h", plan.printHours)
                    )
                    if !plan.materialId.isEmpty {
                        Button {
                            store.openPartTab(materialId: plan.materialId)
                        } label: {
                            HStack(spacing: 4) {
                                Image(systemName: "cube")
                                Text("Open in 3D")
                            }
                            .font(BomcadTheme.body(12, weight: .medium))
                            .foregroundStyle(BomcadTheme.linkBlue)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }

            Spacer(minLength: 12)

            // 3 Primary Stock Actions
            HStack(spacing: 8) {
                Button {
                    activeSheet = .count(prefillResourceId: nil, prefillName: nil)
                } label: {
                    Label("Record Count", systemImage: "list.clipboard")
                }
                .buttonStyle(GlassChipButtonStyle())

                Button {
                    activeSheet = .receipt(prefillResourceId: nil, prefillName: nil, prefillQty: nil)
                } label: {
                    Label("Receive Stock", systemImage: "shippingbox.and.arrow.backward")
                }
                .buttonStyle(GlassChipButtonStyle())

                Button {
                    activeSheet = .completion
                } label: {
                    Label("Record Finished Build", systemImage: "checkmark.circle.fill")
                }
                .buttonStyle(OrangePrimaryButtonStyle())
            }
        }
        .padding(18)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.cardBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(presentation.color.opacity(0.35), lineWidth: 1)
        )
    }

    private func workChip(icon: String, label: String, value: String) -> some View {
        HStack(spacing: 5) {
            Image(systemName: icon)
                .font(.system(size: 11))
                .foregroundStyle(BomcadTheme.textTertiary)
            Text("\(label):")
                .font(BomcadTheme.body(12))
                .foregroundStyle(BomcadTheme.textTertiary)
            Text(value)
                .font(BomcadTheme.mono(12, weight: .medium))
                .monospacedDigit()
                .foregroundStyle(BomcadTheme.textPrimary)
        }
    }

    private func statusPresentation(for rawStatus: String) -> (headline: String, icon: String, color: Color) {
        switch rawStatus.lowercased() {
        case "covered", "ok", "ready", "stock":
            return ("Materials covered", "checkmark.seal.fill", BomcadTheme.okGreen)
        case "estimate", "estimated", "covered_estimate":
            return ("Materials covered · estimate", "checkmark.seal", Color(hex: 0x56B8C4))
        case "short":
            return ("Stock is short", "exclamationmark.triangle.fill", BomcadTheme.accent)
        default:
            return ("Stock records needed", "questionmark.circle.fill", BomcadTheme.warnAmber)
        }
    }

    // MARK: - Gaps Callout

    private var gapsWarningCard: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "info.circle.fill")
                    .foregroundStyle(BomcadTheme.warnAmber)
                Text("Planning Gaps (\(plan.gaps.count))")
                    .font(BomcadTheme.body(13, weight: .semibold))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textPrimary)
            }

            ForEach(plan.gaps) { gap in
                HStack(spacing: 10) {
                    MonospaceBadge(gap.materialId, tint: BomcadTheme.warnAmber, fontSize: 10)
                    Text(gap.description)
                        .font(BomcadTheme.body(12.5, weight: .medium))
                        .foregroundStyle(BomcadTheme.textPrimary)
                    Spacer()
                    Text(gap.reason)
                        .font(BomcadTheme.body(12))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }
            }
        }
        .padding(14)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.warnAmber.opacity(0.09))
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.warnAmber.opacity(0.32), lineWidth: 1)
        )
    }

    // MARK: - Materials & Sub-Assemblies Table

    private var materialsTableCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Materials & Sub-assemblies")
                    .font(BomcadTheme.display(15, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                MonospaceBadge("\(plan.materialsRequired.count)", tint: BomcadTheme.textSecondary)
                Spacer()
                Text("Click a row to inspect in 3D")
                    .font(BomcadTheme.body(11))
                    .foregroundStyle(BomcadTheme.textTertiary)
            }

            if plan.materialsRequired.isEmpty {
                Text("No sub-assemblies or manufactured child parts required.")
                    .font(BomcadTheme.body(12.5))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(14)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(BomcadTheme.windowBg.opacity(0.6))
                    )
            } else {
                VStack(spacing: 0) {
                    HStack(spacing: 8) {
                        Text("PART / ASSEMBLY").frame(maxWidth: .infinity, alignment: .leading)
                        Text("NEEDED").frame(width: 60, alignment: .trailing)
                        Text("FROM STOCK").frame(width: 82, alignment: .trailing)
                        Text("TO MAKE").frame(width: 68, alignment: .trailing)
                    }
                    .font(BomcadTheme.mono(10, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(BomcadTheme.tabBarWell.opacity(0.75))

                    Rectangle().fill(BomcadTheme.hairline).frame(height: 1)

                    LazyVStack(spacing: 0) {
                        ForEach(Array(plan.materialsRequired.enumerated()), id: \.element.id) { idx, row in
                            Button {
                                store.openPartTab(materialId: row.materialId)
                            } label: {
                                HStack(spacing: 8) {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(row.description)
                                            .font(BomcadTheme.body(12.5, weight: .medium))
                                            .foregroundStyle(BomcadTheme.textPrimary)
                                            .lineLimit(1)
                                        HStack(spacing: 6) {
                                            Text(row.materialId)
                                                .font(BomcadTheme.mono(10.5))
                                                .foregroundStyle(BomcadTheme.linkBlue)
                                            if !row.kind.isEmpty {
                                                Text("· \(row.kind)")
                                                    .font(BomcadTheme.body(10.5))
                                                    .foregroundStyle(BomcadTheme.textTertiary)
                                            }
                                        }
                                    }
                                    .frame(maxWidth: .infinity, alignment: .leading)

                                    Text(formatQty(row.needed))
                                        .font(BomcadTheme.mono(12))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textPrimary)
                                        .frame(width: 60, alignment: .trailing)

                                    Text(formatQty(row.fromStock))
                                        .font(BomcadTheme.mono(12))
                                        .monospacedDigit()
                                        .foregroundStyle(row.fromStock > 0 ? BomcadTheme.okGreen : BomcadTheme.textTertiary)
                                        .frame(width: 82, alignment: .trailing)

                                    Text(formatQty(row.toMake))
                                        .font(BomcadTheme.mono(12, weight: .semibold))
                                        .monospacedDigit()
                                        .foregroundStyle(row.toMake > 0 ? BomcadTheme.accent : BomcadTheme.okGreen)
                                        .frame(width: 68, alignment: .trailing)
                                }
                                .padding(.horizontal, 12)
                                .padding(.vertical, 9)
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)

                            if idx + 1 < plan.materialsRequired.count {
                                Rectangle().fill(BomcadTheme.hairline).frame(height: 1)
                            }
                        }
                    }
                }
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.windowBg.opacity(0.75))
                )
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
            }
        }
        .padding(16)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.sidebarBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    // MARK: - Raw Resources & Shelf Stock Table

    private var resourcesTableCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Text("Raw Resources & Shelf Stock")
                    .font(BomcadTheme.display(15, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                MonospaceBadge("\(plan.resourcesRequired.count)", tint: BomcadTheme.textSecondary)

                Spacer()

                HStack(spacing: 4) {
                    ForEach(ResourceSortMode.allCases) { mode in
                        Button(mode.rawValue) {
                            withAnimation(.easeOut(duration: 0.12)) {
                                resourceSortMode = mode
                            }
                        }
                        .buttonStyle(GlassChipButtonStyle(isSelected: resourceSortMode == mode, compact: true))
                    }
                }
            }

            if sortedResources.isEmpty {
                Text("No raw shelf resources required for this selection.")
                    .font(BomcadTheme.body(12.5))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(14)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(BomcadTheme.windowBg.opacity(0.6))
                    )
            } else {
                VStack(spacing: 0) {
                    HStack(spacing: 8) {
                        Text("RESOURCE").frame(maxWidth: .infinity, alignment: .leading)
                        Text("NEEDED").frame(width: 68, alignment: .trailing)
                        Text("AVAILABLE").frame(width: 74, alignment: .trailing)
                        Text("SHORT").frame(width: 64, alignment: .trailing)
                        Text("STATUS").frame(width: 82, alignment: .center)
                        Text("").frame(width: 28)
                    }
                    .font(BomcadTheme.mono(10, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(BomcadTheme.tabBarWell.opacity(0.75))

                    Rectangle().fill(BomcadTheme.hairline).frame(height: 1)

                    LazyVStack(spacing: 0) {
                        ForEach(Array(sortedResources.enumerated()), id: \.element.id) { idx, row in
                            HStack(spacing: 8) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(row.name)
                                        .font(BomcadTheme.body(12.5, weight: .medium))
                                        .foregroundStyle(BomcadTheme.textPrimary)
                                        .lineLimit(1)

                                    HStack(spacing: 6) {
                                        Text(row.unit)
                                            .font(BomcadTheme.mono(10))
                                            .foregroundStyle(BomcadTheme.textTertiary)
                                        if !row.category.isEmpty {
                                            Text("· \(row.category)")
                                                .font(BomcadTheme.body(10.5))
                                                .foregroundStyle(BomcadTheme.textTertiary)
                                                .lineLimit(1)
                                        }
                                        if row.incoming > 0 {
                                            Text("· +\(formatQty(row.incoming)) incoming")
                                                .font(BomcadTheme.mono(10))
                                                .monospacedDigit()
                                                .foregroundStyle(Color(hex: 0x4AA3FF))
                                        }
                                    }
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)

                                Text(formatQty(row.needed))
                                    .font(BomcadTheme.mono(12))
                                    .monospacedDigit()
                                    .foregroundStyle(BomcadTheme.textPrimary)
                                    .frame(width: 68, alignment: .trailing)

                                Text(row.available.map(formatQty) ?? "—")
                                    .font(BomcadTheme.mono(12))
                                    .monospacedDigit()
                                    .foregroundStyle(row.available == nil ? BomcadTheme.textTertiary : BomcadTheme.textSecondary)
                                    .frame(width: 74, alignment: .trailing)

                                Text(row.short.map { $0 > 0 ? formatQty($0) : "—" } ?? "—")
                                    .font(BomcadTheme.mono(12, weight: .semibold))
                                    .monospacedDigit()
                                    .foregroundStyle((row.short ?? 0) > 0 ? BomcadTheme.accent : BomcadTheme.textTertiary)
                                    .frame(width: 64, alignment: .trailing)

                                resourceStatusPill(row.status, estimated: row.estimated)
                                    .frame(width: 82, alignment: .center)

                                Button {
                                    activeSheet = .receipt(
                                        prefillResourceId: row.resourceId,
                                        prefillName: row.name,
                                        prefillQty: max(1, row.short ?? row.needed)
                                    )
                                } label: {
                                    Image(systemName: "plus.circle")
                                        .font(.system(size: 13))
                                        .foregroundStyle(BomcadTheme.textSecondary)
                                }
                                .buttonStyle(.plain)
                                .help("Receive stock for \(row.name)")
                                .frame(width: 28, alignment: .trailing)
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 9)

                            if idx + 1 < sortedResources.count {
                                Rectangle().fill(BomcadTheme.hairline).frame(height: 1)
                            }
                        }
                    }
                }
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.windowBg.opacity(0.75))
                )
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
            }
        }
        .padding(16)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.sidebarBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func resourceStatusPill(_ raw: String, estimated: Bool) -> some View {
        let lower = raw.lowercased()
        let (label, tint): (String, Color) = {
            switch lower {
            case "short":
                return ("Short", BomcadTheme.accent)
            case "covered", "stock", "ok":
                return (estimated ? "Estimate" : "Covered", estimated ? Color(hex: 0x56B8C4) : BomcadTheme.okGreen)
            case "estimate", "estimated":
                return ("Estimate", Color(hex: 0x56B8C4))
            case "incoming":
                return ("Incoming", Color(hex: 0x4AA3FF))
            default:
                return ("Unknown", BomcadTheme.textTertiary)
            }
        }()
        return MonospaceBadge(label, tint: tint, fontSize: 10)
    }

    private func statusPriority(_ raw: String) -> Int {
        switch raw.lowercased() {
        case "short": return 0
        case "unknown": return 1
        case "incoming": return 2
        case "estimate", "estimated": return 3
        default: return 4
        }
    }

    private func formatQty(_ val: Double) -> String {
        if abs(val.rounded() - val) < 0.005 {
            return String(format: "%.0f", val)
        }
        return String(format: "%.2f", val)
    }
}

// MARK: - Sheet 1: Record Finished Build (Completion)

private struct RecordFinishedBuildSheet: View {
    let plan: BuildPlanResponse
    let store: AppStore
    @Environment(\.dismiss) private var dismiss

    struct EditableInputRow: Identifiable {
        let id = UUID()
        var included: Bool
        var resourceId: String?
        var materialId: String?
        var label: String
        var quantityText: String
        var unit: String
        var estimated: Bool
    }

    @State private var outputQuantity: Int
    @State private var finish: String
    @State private var attendedMinutesText: String
    @State private var note: String = ""
    @State private var inputs: [EditableInputRow]
    @State private var errorMessage: String?

    init(plan: BuildPlanResponse, store: AppStore) {
        self.plan = plan
        self.store = store
        self._outputQuantity = State(initialValue: max(1, plan.quantity))
        self._finish = State(initialValue: plan.finish.isEmpty ? "white" : plan.finish)
        self._attendedMinutesText = State(
            initialValue: plan.attendedMinutes > 0 ? String(format: "%.0f", plan.attendedMinutes) : ""
        )

        var seeded: [EditableInputRow] = []
        for res in plan.resourcesRequired where res.needed > 0 && !res.resourceId.isEmpty {
            let formatted = abs(res.needed.rounded() - res.needed) < 0.005
                ? String(format: "%.0f", res.needed)
                : String(format: "%.2f", res.needed)
            seeded.append(
                EditableInputRow(
                    included: true,
                    resourceId: res.resourceId,
                    materialId: nil,
                    label: res.name,
                    quantityText: formatted,
                    unit: res.unit,
                    estimated: res.estimated
                )
            )
        }
        if seeded.isEmpty {
            for mat in plan.materialsRequired where mat.needed > 0 && mat.materialId != plan.materialId {
                seeded.append(
                    EditableInputRow(
                        included: true,
                        resourceId: nil,
                        materialId: mat.materialId,
                        label: "\(mat.materialId) · \(mat.description)",
                        quantityText: String(format: "%.0f", mat.needed),
                        unit: "ea",
                        estimated: false
                    )
                )
            }
        }
        self._inputs = State(initialValue: seeded)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Record Finished Build")
                        .font(BomcadTheme.display(18, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                    Text("\(plan.materialName) (\(plan.materialId))")
                        .font(BomcadTheme.body(12.5))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }
                Spacer()
                MonospaceBadge("COMPLETION", tint: BomcadTheme.accent)
            }

            Rectangle().fill(BomcadTheme.hairline).frame(height: 1)

            HStack(spacing: 14) {
                VStack(alignment: .leading, spacing: 5) {
                    Text("OUTPUT QUANTITY")
                        .font(BomcadTheme.mono(10, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    HStack(spacing: 8) {
                        Button { outputQuantity = max(1, outputQuantity - 1) } label: {
                            Image(systemName: "minus")
                        }
                        .buttonStyle(GlassChipButtonStyle(compact: true))
                        Text("\(outputQuantity)")
                            .font(BomcadTheme.mono(15, weight: .bold))
                            .monospacedDigit()
                            .foregroundStyle(BomcadTheme.textPrimary)
                            .frame(minWidth: 32)
                        Button { outputQuantity = min(100, outputQuantity + 1) } label: {
                            Image(systemName: "plus")
                        }
                        .buttonStyle(GlassChipButtonStyle(compact: true))
                    }
                }

                VStack(alignment: .leading, spacing: 5) {
                    Text("FINISH")
                        .font(BomcadTheme.mono(10, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    HStack(spacing: 4) {
                        Button("White") { finish = "white" }
                            .buttonStyle(GlassChipButtonStyle(isSelected: finish.lowercased() == "white", compact: true))
                        Button("Black") { finish = "black" }
                            .buttonStyle(GlassChipButtonStyle(isSelected: finish.lowercased() == "black", compact: true))
                    }
                }

                VStack(alignment: .leading, spacing: 5) {
                    Text("ATTENDED MIN")
                        .font(BomcadTheme.mono(10, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    TextField("Minutes", text: $attendedMinutesText)
                        .textFieldStyle(.plain)
                        .font(BomcadTheme.mono(13))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .padding(.horizontal, 9)
                        .padding(.vertical, 6)
                        .frame(width: 96)
                        .background(RoundedRectangle(cornerRadius: 7).fill(BomcadTheme.windowBg))
                        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(BomcadTheme.hairline, lineWidth: 1))
                }
            }

            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text("INPUTS CONSUMED (\(inputs.filter(\.included).count))")
                        .font(BomcadTheme.mono(10, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textTertiary)
                    Spacer()
                    Text("Check items actually drawn from shelf")
                        .font(BomcadTheme.body(11))
                        .foregroundStyle(BomcadTheme.textTertiary)
                }

                ScrollView {
                    LazyVStack(spacing: 6) {
                        ForEach($inputs) { $item in
                            HStack(spacing: 10) {
                                Toggle("", isOn: $item.included)
                                    .toggleStyle(.checkbox)
                                    .labelsHidden()

                                Text(item.label)
                                    .font(BomcadTheme.body(12))
                                    .foregroundStyle(item.included ? BomcadTheme.textPrimary : BomcadTheme.textTertiary)
                                    .lineLimit(1)
                                    .frame(maxWidth: .infinity, alignment: .leading)

                                TextField("Qty", text: $item.quantityText)
                                    .textFieldStyle(.plain)
                                    .font(BomcadTheme.mono(12))
                                    .monospacedDigit()
                                    .multilineTextAlignment(.trailing)
                                    .foregroundStyle(BomcadTheme.textPrimary)
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 4)
                                    .frame(width: 66)
                                    .background(RoundedRectangle(cornerRadius: 5).fill(BomcadTheme.windowBg))
                                    .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(BomcadTheme.hairline, lineWidth: 1))

                                Text(item.unit)
                                    .font(BomcadTheme.mono(11))
                                    .foregroundStyle(BomcadTheme.textTertiary)
                                    .frame(width: 38, alignment: .leading)
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .background(RoundedRectangle(cornerRadius: 7).fill(BomcadTheme.cardBg))
                        }
                    }
                }
                .frame(height: 190)
            }

            VStack(alignment: .leading, spacing: 5) {
                Text("BUILD NOTE (OPTIONAL)")
                    .font(BomcadTheme.mono(10, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                TextField("Serial number, batch note, or operator…", text: $note)
                    .textFieldStyle(.plain)
                    .font(BomcadTheme.body(13))
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .padding(9)
                    .background(RoundedRectangle(cornerRadius: 7).fill(BomcadTheme.windowBg))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(BomcadTheme.hairline, lineWidth: 1))
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(BomcadTheme.body(12))
                    .foregroundStyle(BomcadTheme.errorRed)
            }

            HStack {
                if !plan.canRecordStock {
                    Text("Note: current project may have read-only stock.")
                        .font(BomcadTheme.body(11.5))
                        .foregroundStyle(BomcadTheme.warnAmber)
                }
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(GlassChipButtonStyle())
                Button {
                    submitCompletion()
                } label: {
                    Label("Record Completion", systemImage: "checkmark.circle.fill")
                }
                .buttonStyle(OrangePrimaryButtonStyle())
            }
        }
        .padding(22)
        .frame(width: 560)
        .background(BomcadTheme.sidebarBg)
    }

    private func submitCompletion() {
        var completionInputs: [StockCompletionInput] = []
        for item in inputs where item.included {
            guard let qty = Double(item.quantityText.trimmingCharacters(in: .whitespacesAndNewlines)),
                  qty.isFinite, qty > 0 else {
                errorMessage = "Enter a valid positive quantity for \(item.label)."
                return
            }
            completionInputs.append(
                StockCompletionInput(
                    resource: item.resourceId,
                    material: item.materialId,
                    finish: item.materialId != nil ? finish : nil,
                    quantity: qty,
                    unit: item.unit,
                    estimated: item.estimated
                )
            )
        }
        guard !completionInputs.isEmpty else {
            errorMessage = "Select at least one input consumed in this build."
            return
        }

        let mins = Double(attendedMinutesText.trimmingCharacters(in: .whitespacesAndNewlines))
        let event = StockEventInput(
            kind: "completion",
            note: note.trimmingCharacters(in: .whitespacesAndNewlines),
            output: StockCompletionOutput(
                material: plan.materialId,
                quantity: UInt32(max(1, outputQuantity)),
                finish: finish.isEmpty ? nil : finish
            ),
            inputs: completionInputs,
            attendedMinutes: mins
        )

        if store.recordStockEvent(event) != nil {
            dismiss()
        } else {
            errorMessage = "Could not record finished build. Verify stock ledger is writable."
        }
    }
}

// MARK: - Sheet 2: Receive Stock / Record Physical Count

private struct StockEventAdjustmentSheet: View {
    enum Mode {
        case receipt
        case count

        var title: String {
            switch self {
            case .receipt: return "Receive Stock"
            case .count: return "Record Physical Count"
            }
        }

        var kind: String {
            switch self {
            case .receipt: return "receipt"
            case .count: return "count"
            }
        }

        var ctaLabel: String {
            switch self {
            case .receipt: return "Record Receipt"
            case .count: return "Save Count"
            }
        }
    }

    enum TargetKind: String, CaseIterable, Identifiable {
        case resource = "Shelf Resource"
        case material = "Catalog Part"
        var id: String { rawValue }
    }

    let mode: Mode
    let store: AppStore
    let plan: BuildPlanResponse
    @Environment(\.dismiss) private var dismiss

    @State private var targetKind: TargetKind
    @State private var selectedResourceId: String
    @State private var selectedMaterialId: String
    @State private var finish: String = ""
    @State private var quantityText: String
    @State private var estimated: Bool = false
    @State private var note: String = ""
    @State private var errorMessage: String?

    private struct ResourceChoice: Identifiable, Hashable {
        let id: String
        let name: String
        let unit: String
    }

    private var availableResources: [ResourceChoice] {
        var seen = Set<String>()
        var choices: [ResourceChoice] = []
        for r in plan.resourcesRequired where !r.resourceId.isEmpty {
            if seen.insert(r.resourceId).inserted {
                choices.append(ResourceChoice(id: r.resourceId, name: r.name, unit: r.unit))
            }
        }
        for s in store.costDashboard.shortagesForHorizon where !s.resourceId.isEmpty {
            if seen.insert(s.resourceId).inserted {
                choices.append(ResourceChoice(id: s.resourceId, name: s.name, unit: s.unit))
            }
        }
        return choices.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    init(
        mode: Mode,
        store: AppStore,
        plan: BuildPlanResponse,
        prefillResourceId: String?,
        prefillResourceName: String?,
        prefillQuantity: Double?
    ) {
        self.mode = mode
        self.store = store
        self.plan = plan

        let hasRes = (prefillResourceId?.isEmpty == false) || !plan.resourcesRequired.isEmpty
        self._targetKind = State(initialValue: hasRes ? .resource : .material)
        self._selectedResourceId = State(initialValue: prefillResourceId ?? plan.resourcesRequired.first?.resourceId ?? "")
        self._selectedMaterialId = State(initialValue: plan.materialId.isEmpty ? (store.parts.first?.id ?? "") : plan.materialId)

        if let q = prefillQuantity {
            let formatted = abs(q.rounded() - q) < 0.005 ? String(format: "%.0f", q) : String(format: "%.2f", q)
            self._quantityText = State(initialValue: formatted)
        } else {
            self._quantityText = State(initialValue: mode == .receipt ? "1" : "0")
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                VStack(alignment: .leading, spacing: 3) {
                    Text(mode.title)
                        .font(BomcadTheme.display(18, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                    Text(mode == .receipt ? "Add incoming quantity to shelf inventory." : "Set the verified physical on-hand count.")
                        .font(BomcadTheme.body(12.5))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }
                Spacer()
                MonospaceBadge(mode.kind.uppercased(), tint: mode == .receipt ? BomcadTheme.okGreen : BomcadTheme.linkBlue)
            }

            Rectangle().fill(BomcadTheme.hairline).frame(height: 1)

            // Target type selector
            HStack(spacing: 6) {
                ForEach(TargetKind.allCases) { kind in
                    Button(kind.rawValue) {
                        targetKind = kind
                    }
                    .buttonStyle(GlassChipButtonStyle(isSelected: targetKind == kind, compact: true))
                }
                Spacer()
            }

            if targetKind == .resource {
                VStack(alignment: .leading, spacing: 6) {
                    Text("RESOURCE")
                        .font(BomcadTheme.mono(10, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)

                    if availableResources.isEmpty {
                        TextField("Resource ID", text: $selectedResourceId)
                            .textFieldStyle(.plain)
                            .font(BomcadTheme.mono(13))
                            .foregroundStyle(BomcadTheme.textPrimary)
                            .padding(9)
                            .background(RoundedRectangle(cornerRadius: 7).fill(BomcadTheme.windowBg))
                    } else {
                        Picker("Resource", selection: $selectedResourceId) {
                            ForEach(availableResources) { res in
                                Text("\(res.name) (\(res.unit))").tag(res.id)
                            }
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            } else {
                VStack(alignment: .leading, spacing: 6) {
                    Text("MATERIAL")
                        .font(BomcadTheme.mono(10, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)

                    Picker("Material", selection: $selectedMaterialId) {
                        ForEach(store.parts) { mat in
                            Text("\(mat.id) — \(mat.displayName)").tag(mat.id)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.menu)
                    .frame(maxWidth: .infinity, alignment: .leading)

                    HStack(spacing: 6) {
                        Text("Finish:")
                            .font(BomcadTheme.body(12))
                            .foregroundStyle(BomcadTheme.textSecondary)
                        Button("Any") { finish = "" }
                            .buttonStyle(GlassChipButtonStyle(isSelected: finish.isEmpty, compact: true))
                        Button("White") { finish = "white" }
                            .buttonStyle(GlassChipButtonStyle(isSelected: finish == "white", compact: true))
                        Button("Black") { finish = "black" }
                            .buttonStyle(GlassChipButtonStyle(isSelected: finish == "black", compact: true))
                    }
                    .padding(.top, 4)
                }
            }

            HStack(spacing: 14) {
                VStack(alignment: .leading, spacing: 6) {
                    Text(mode == .receipt ? "QUANTITY RECEIVED" : "PHYSICAL COUNT ON HAND")
                        .font(BomcadTheme.mono(10, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)

                    TextField("0", text: $quantityText)
                        .textFieldStyle(.plain)
                        .font(BomcadTheme.mono(16, weight: .bold))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .padding(10)
                        .frame(width: 150)
                        .background(RoundedRectangle(cornerRadius: 8).fill(BomcadTheme.windowBg))
                        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1))
                }

                Toggle("Mark as estimate", isOn: $estimated)
                    .toggleStyle(.checkbox)
                    .font(BomcadTheme.body(12.5))
                    .foregroundStyle(BomcadTheme.textSecondary)
                    .padding(.top, 18)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("NOTE (OPTIONAL)")
                    .font(BomcadTheme.mono(10, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                TextField("Order #, bin location, or audit note…", text: $note)
                    .textFieldStyle(.plain)
                    .font(BomcadTheme.body(13))
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .padding(9)
                    .background(RoundedRectangle(cornerRadius: 7).fill(BomcadTheme.windowBg))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(BomcadTheme.hairline, lineWidth: 1))
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(BomcadTheme.body(12))
                    .foregroundStyle(BomcadTheme.errorRed)
            }

            HStack {
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(GlassChipButtonStyle())
                Button {
                    submit()
                } label: {
                    Label(mode.ctaLabel, systemImage: "checkmark")
                }
                .buttonStyle(OrangePrimaryButtonStyle())
            }
        }
        .padding(22)
        .frame(width: 470)
        .background(BomcadTheme.sidebarBg)
    }

    private func submit() {
        guard let qty = Double(quantityText.trimmingCharacters(in: .whitespacesAndNewlines)),
              qty.isFinite,
              (mode == .receipt ? qty > 0 : qty >= 0) else {
            errorMessage = mode == .receipt
                ? "Enter a positive quantity greater than zero."
                : "Enter a zero or positive physical count."
            return
        }

        let resId = targetKind == .resource ? selectedResourceId.trimmingCharacters(in: .whitespacesAndNewlines) : ""
        let matId = targetKind == .material ? selectedMaterialId.trimmingCharacters(in: .whitespacesAndNewlines) : ""

        if resId.isEmpty && matId.isEmpty {
            errorMessage = "Select a resource or catalog material."
            return
        }

        let input = StockEventInput(
            kind: mode.kind,
            resource: resId.isEmpty ? nil : resId,
            material: matId.isEmpty ? nil : matId,
            finish: (!matId.isEmpty && !finish.isEmpty) ? finish : nil,
            quantity: qty,
            estimated: estimated,
            note: note.trimmingCharacters(in: .whitespacesAndNewlines)
        )

        if store.recordStockEvent(input) != nil {
            dismiss()
        } else {
            errorMessage = "Failed to record stock event."
        }
    }
}
