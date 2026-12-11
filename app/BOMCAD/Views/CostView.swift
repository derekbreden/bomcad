import SwiftUI

// MARK: - Cost Place View ("Plan the next machine")

public struct CostView: View {
    @Environment(AppStore.self) private var envStore: AppStore?
    private let injectedStore: AppStore?

    @State private var shortageFilter: ShortageFilter = .short
    @State private var shortageSearch: String = ""
    @State private var breakdownExpanded: Bool = true
    @State private var activeBreakdownTab: BreakdownTab = .categories
    @State private var expandedCategoryIds: Set<String> = []
    @State private var expandedLaborIds: Set<String> = []

    // Investment recovery interactive controls
    @State private var recoveryTargetUnits: Double = 15
    @State private var recoverySalePrice: Double = 0
    @State private var didSeedRecoveryPrice: Bool = false

    // Quick-receive modal sheet
    @State private var receiveSheetRow: ShortageRow?

    // Forecast segment palette
    private static let colorOnShelf = Color(hex: 0x3AD9A0)
    private static let colorEstimate = Color(hex: 0x56B8C4)
    private static let colorIncoming = Color(hex: 0x4AA3FF)
    private static let colorShort = Color(hex: 0xFF7A3C)
    private static let colorUnknown = Color(hex: 0x74838A)

    public enum ShortageFilter: String, CaseIterable, Identifiable {
        case short = "Short"
        case unknown = "Unknown"
        case incoming = "Incoming"
        case all = "All"

        public var id: String { rawValue }
    }

    public enum BreakdownTab: String, CaseIterable, Identifiable {
        case categories
        case labor
        case machineTime
        case investmentRecovery

        public var id: String { rawValue }
    }

    public init(store: AppStore? = nil) {
        self.injectedStore = store
    }

    private var store: AppStore {
        guard let resolved = injectedStore ?? envStore else {
            preconditionFailure("CostView requires AppStore in environment or initializer.")
        }
        return resolved
    }

    private var dashboard: CostDashboard { store.costDashboard }

    private var activeFinishNormalized: String {
        let f = (store.costFinish.isEmpty ? dashboard.finish : store.costFinish)
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
        return f == "black" ? "black" : "white"
    }

    private var forecastUnits: [UnitForecastPoint] {
        let sorted = dashboard.units.sorted { $0.unit < $1.unit }
        return Array(sorted.prefix(10))
    }

    private var selectedHorizon: Int {
        max(1, store.costHorizon)
    }

    private var filteredShortages: [ShortageRow] {
        let q = shortageSearch.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return dashboard.shortagesForHorizon.filter { row in
            let status = row.status.lowercased()
            switch shortageFilter {
            case .short:
                if status != "short" && (row.shortfall ?? 0) <= 0 { return false }
            case .unknown:
                if status != "unknown" { return false }
            case .incoming:
                if status != "incoming" && row.incoming <= 0 { return false }
            case .all:
                break
            }
            guard !q.isEmpty else { return true }
            return row.name.lowercased().contains(q)
                || row.resourceId.lowercased().contains(q)
                || row.category.lowercased().contains(q)
                || row.supplier.lowercased().contains(q)
        }
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                headerBar
                kpiStrip
                forecastPanel
                shortagesPanel
                collapsibleBreakdownSection
            }
            .padding(24)
            .frame(maxWidth: 1320, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .center)
        }
        .background(BomcadTheme.windowBg)
        .onAppear {
            if !didSeedRecoveryPrice {
                recoverySalePrice = dashboard.salePriceUsd > 0 ? dashboard.salePriceUsd : 4495
                didSeedRecoveryPrice = true
            }
            if dashboard.shortagesForHorizon.filter({ $0.status.lowercased() == "short" || ($0.shortfall ?? 0) > 0 }).isEmpty {
                shortageFilter = .all
            }
        }
        .onChange(of: dashboard.salePriceUsd) { _, newVal in
            if !didSeedRecoveryPrice && newVal > 0 {
                recoverySalePrice = newVal
                didSeedRecoveryPrice = true
            }
        }
        .sheet(item: $receiveSheetRow) { row in
            CostQuickReceiveSheet(row: row, store: store)
        }
    }

    // MARK: - Header Bar

    private var headerBar: some View {
        HStack(alignment: .center, spacing: 14) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Cost — Plan the next machine")
                    .font(BomcadTheme.display(22, weight: .bold))
                    .foregroundStyle(BomcadTheme.textPrimary)

                HStack(spacing: 10) {
                    Text("\(dashboard.bomLineCount) BOM lines")
                        .font(BomcadTheme.mono(11.5, weight: .medium))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textTertiary)

                    if let stockAsOf = dashboard.stockAsOf, !stockAsOf.isEmpty {
                        MonospaceBadge("Stock as of \(stockAsOf)", tint: Self.colorOnShelf)
                    } else if let checkedAt = dashboard.checkedAt, !checkedAt.isEmpty {
                        MonospaceBadge("Checked \(checkedAt)", tint: BomcadTheme.textSecondary)
                    }

                    if dashboard.taxRate > 0 {
                        MonospaceBadge(
                            "Tax \(String(format: "%.2f%%", dashboard.taxRate * 100))",
                            tint: BomcadTheme.textSecondary
                        )
                    }
                }
            }

            Spacer()

            // White / Black finish segmented switch
            HStack(spacing: 4) {
                finishPill(title: "White", value: "white", swatch: Color(hex: 0xECEFF1))
                finishPill(title: "Black", value: "black", swatch: Color(hex: 0x222629))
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

            Button {
                store.refreshCost(finish: activeFinishNormalized, horizon: selectedHorizon)
                store.showToast("Cost model refreshed")
            } label: {
                Image(systemName: "arrow.clockwise")
            }
            .buttonStyle(GlassChipButtonStyle(compact: true))
            .help("Refresh cost forecast")
        }
    }

    private func finishPill(title: String, value: String, swatch: Color) -> some View {
        let isSelected = activeFinishNormalized == value
        return Button {
            withAnimation(.easeOut(duration: 0.14)) {
                store.refreshCost(finish: value, horizon: selectedHorizon)
            }
        } label: {
            HStack(spacing: 6) {
                Circle()
                    .fill(swatch)
                    .frame(width: 10, height: 10)
                    .overlay(Circle().strokeBorder(Color.white.opacity(0.35), lineWidth: 0.8))
                Text(title)
            }
        }
        .buttonStyle(GlassChipButtonStyle(isSelected: isSelected, compact: true))
    }

    // MARK: - 4-Card KPI Strip

    private var kpiStrip: some View {
        let laborDuration = formatDuration(dashboard.laborMinutes * 60.0)
        let rateString = dashboard.laborRatePerHour > 0
            ? "\(formatUSD(dashboard.laborRatePerHour, decimals: 0))/h"
            : "—"

        return LazyVGrid(
            columns: [GridItem(.adaptive(minimum: 220, maximum: 340), spacing: 14)],
            spacing: 14
        ) {
            kpiCard(
                label: "PARTS PER UNIT",
                value: formatUSD(dashboard.partsTotalUsd),
                accentValue: false,
                badgeText: (dashboard.partial || dashboard.unpricedLineCount > 0)
                    ? "Partial · \(dashboard.unpricedLineCount) unpriced"
                    : "\(dashboard.bomLineCount) priced",
                badgeTint: (dashboard.partial || dashboard.unpricedLineCount > 0)
                    ? BomcadTheme.warnAmber
                    : Self.colorOnShelf,
                subtitle: dashboard.unpricedLineCount > 0
                    ? "Includes all quoted BOM lines"
                    : "All bill of materials lines priced"
            )

            kpiCard(
                label: "LABOR PER UNIT",
                value: formatUSD(dashboard.laborUsd),
                accentValue: false,
                badgeText: "\(dashboard.laborOpCount) ops",
                badgeTint: BomcadTheme.textSecondary,
                subtitle: "\(laborDuration) at \(rateString)"
            )

            kpiCard(
                label: "KNOWN UNIT BUILD COST",
                value: formatUSD(dashboard.unitCostUsd),
                accentValue: true,
                badgeText: dashboard.batchSize.map { "Batch \($0)" } ?? "Unit 1",
                badgeTint: BomcadTheme.accent,
                subtitle: dashboard.recoveryCostUsd.map { "With recovery: \(formatUSD($0))" }
                    ?? "Parts + attended shop labor"
            )

            kpiCard(
                label: "PRINT & TURN TIME",
                value: "\(String(format: "%.1f", dashboard.printHours)) h",
                accentValue: false,
                badgeText: dashboard.unitsPerYear > 0 ? "\(dashboard.unitsPerYear)/yr" : "\(dashboard.printers) printer\(dashboard.printers == 1 ? "" : "s")",
                badgeTint: Self.colorIncoming,
                subtitle: "\(String(format: "%.1f", dashboard.printWallHours)) h wall · \(String(format: "%.1f", dashboard.turnDays))d turn"
            )
        }
    }

    private func kpiCard(
        label: String,
        value: String,
        accentValue: Bool,
        badgeText: String,
        badgeTint: Color,
        subtitle: String
    ) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .center, spacing: 6) {
                Text(label)
                    .font(BomcadTheme.mono(10, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .tracking(0.6)
                Spacer()
                MonospaceBadge(badgeText, tint: badgeTint, fontSize: 10)
            }

            Text(value)
                .font(BomcadTheme.mono(25, weight: .bold))
                .monospacedDigit()
                .foregroundStyle(accentValue ? BomcadTheme.accent : BomcadTheme.textPrimary)

            Text(subtitle)
                .font(BomcadTheme.body(12))
                .monospacedDigit()
                .foregroundStyle(BomcadTheme.textSecondary)
                .lineLimit(1)
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.cardBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(
                    accentValue ? BomcadTheme.accent.opacity(0.35) : BomcadTheme.hairline,
                    lineWidth: 1
                )
        )
    }

    // MARK: - Unit 1 → Unit 10 Interactive Forecast Panel

    private var forecastPanel: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(alignment: .center, spacing: 12) {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Unit 1 → Unit 10 Interactive Forecast")
                        .font(BomcadTheme.display(16, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                    Text("Select a production horizon to inspect shelf coverage, extra purchase cash, and line shortages.")
                        .font(BomcadTheme.body(12))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }

                Spacer()

                // Coverage legend
                HStack(spacing: 12) {
                    legendDot("On Shelf", color: Self.colorOnShelf)
                    legendDot("Estimate", color: Self.colorEstimate)
                    legendDot("Incoming", color: Self.colorIncoming)
                    legendDot("Short", color: Self.colorShort)
                    legendDot("Unknown", color: Self.colorUnknown)
                }
            }

            // Interactive Unit 1..10 selector bar
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    let units = forecastUnits.isEmpty
                        ? (1...10).map { UnitForecastPoint(unit: $0) }
                        : forecastUnits
                    ForEach(units) { point in
                        let isSelected = point.unit == selectedHorizon
                        Button {
                            withAnimation(.easeOut(duration: 0.14)) {
                                store.refreshCost(finish: nil, horizon: point.unit)
                            }
                        } label: {
                            HStack(spacing: 6) {
                                Circle()
                                    .fill(point.ready ? Self.colorOnShelf : (point.covered ? Self.colorEstimate : Self.colorShort))
                                    .frame(width: 6.5, height: 6.5)
                                Text("Unit \(point.unit)")
                                    .font(BomcadTheme.mono(12, weight: isSelected ? .bold : .medium))
                                    .monospacedDigit()
                            }
                        }
                        .buttonStyle(GlassChipButtonStyle(isSelected: isSelected, accentTint: BomcadTheme.accent, compact: true))
                    }
                }
            }

            // Visual stacked horizontal coverage bars per unit
            if !forecastUnits.isEmpty {
                VStack(spacing: 8) {
                    ForEach(forecastUnits) { point in
                        forecastRow(point: point)
                    }
                }
            } else {
                Text("No unit forecast data available for this project.")
                    .font(BomcadTheme.body(12.5))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(.vertical, 8)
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

    private func forecastRow(point: UnitForecastPoint) -> some View {
        let isSelected = point.unit == selectedHorizon
        let c = point.counts
        let total = max(1, max(point.totalLines, c.stock + c.estimate + c.incoming + c.planned + c.short + c.unknown))

        return Button {
            withAnimation(.easeOut(duration: 0.14)) {
                store.refreshCost(finish: nil, horizon: point.unit)
            }
        } label: {
            HStack(spacing: 12) {
                HStack(spacing: 6) {
                    Image(systemName: point.ready ? "checkmark.circle.fill" : (point.covered ? "clock.badge.checkmark" : "exclamationmark.triangle.fill"))
                        .font(.system(size: 12))
                        .foregroundStyle(point.ready ? Self.colorOnShelf : (point.covered ? Self.colorEstimate : Self.colorShort))
                    Text("Unit \(point.unit)")
                        .font(BomcadTheme.mono(12, weight: isSelected ? .bold : .medium))
                        .monospacedDigit()
                        .foregroundStyle(isSelected ? BomcadTheme.textPrimary : BomcadTheme.textSecondary)
                }
                .frame(width: 78, alignment: .leading)

                // Stacked horizontal coverage bar
                GeometryReader { geo in
                    let w = max(1, geo.size.width)
                    HStack(spacing: 1) {
                        if c.stock > 0 {
                            Rectangle()
                                .fill(Self.colorOnShelf)
                                .frame(width: w * CGFloat(c.stock) / CGFloat(total))
                        }
                        if c.estimate > 0 {
                            Rectangle()
                                .fill(Self.colorEstimate)
                                .frame(width: w * CGFloat(c.estimate) / CGFloat(total))
                        }
                        if c.incoming + c.planned > 0 {
                            Rectangle()
                                .fill(Self.colorIncoming)
                                .frame(width: w * CGFloat(c.incoming + c.planned) / CGFloat(total))
                        }
                        if c.short > 0 {
                            Rectangle()
                                .fill(Self.colorShort)
                                .frame(width: w * CGFloat(c.short) / CGFloat(total))
                        }
                        if c.unknown > 0 {
                            Rectangle()
                                .fill(Self.colorUnknown)
                                .frame(width: w * CGFloat(c.unknown) / CGFloat(total))
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(height: 12)
                .background(BomcadTheme.tabBarWell)
                .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))

                // Exact counts pill strip
                HStack(spacing: 8) {
                    countMicroChip(c.stock, color: Self.colorOnShelf)
                    if c.estimate > 0 { countMicroChip(c.estimate, color: Self.colorEstimate) }
                    if c.incoming > 0 { countMicroChip(c.incoming, color: Self.colorIncoming) }
                    countMicroChip(c.short, color: Self.colorShort)
                    if c.unknown > 0 { countMicroChip(c.unknown, color: Self.colorUnknown) }
                }
                .frame(minWidth: 145, alignment: .trailing)

                // Cash needed readout
                VStack(alignment: .trailing, spacing: 1) {
                    Text(point.extraPartsUsd > 0 ? "+\(formatUSD(point.extraPartsUsd, decimals: 0)) cash" : "$0 extra")
                        .font(BomcadTheme.mono(11.5, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(point.extraPartsUsd > 0 ? BomcadTheme.accent : Self.colorOnShelf)
                    Text("Base \(formatUSD(point.baselinePartsUsd, decimals: 0))")
                        .font(BomcadTheme.mono(10))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textTertiary)
                }
                .frame(width: 112, alignment: .trailing)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(isSelected ? BomcadTheme.cardBg : BomcadTheme.windowBg.opacity(0.45))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .strokeBorder(
                        isSelected ? BomcadTheme.accent.opacity(0.75) : BomcadTheme.hairline,
                        lineWidth: isSelected ? 1.5 : 1
                    )
            )
        }
        .buttonStyle(.plain)
    }

    private func countMicroChip(_ count: Int, color: Color) -> some View {
        HStack(spacing: 3) {
            Circle()
                .fill(color)
                .frame(width: 5.5, height: 5.5)
            Text("\(count)")
                .font(BomcadTheme.mono(10.5, weight: .medium))
                .monospacedDigit()
                .foregroundStyle(count > 0 ? BomcadTheme.textPrimary : BomcadTheme.textTertiary)
        }
    }

    private func legendDot(_ title: String, color: Color) -> some View {
        HStack(spacing: 5) {
            Circle()
                .fill(color)
                .frame(width: 7, height: 7)
            Text(title)
                .font(BomcadTheme.body(11.5, weight: .medium))
                .foregroundStyle(BomcadTheme.textSecondary)
        }
    }

    // MARK: - Shortages for Unit N Table

    private var shortagesPanel: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                HStack(spacing: 8) {
                    Text("Shortages for Unit \(selectedHorizon)")
                        .font(BomcadTheme.display(16, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textPrimary)

                    MonospaceBadge(
                        "\(filteredShortages.count)",
                        tint: filteredShortages.isEmpty ? Self.colorOnShelf : Self.colorShort
                    )
                }

                Spacer()

                // Search input
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 11))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    TextField("Filter resources…", text: $shortageSearch)
                        .textFieldStyle(.plain)
                        .font(BomcadTheme.body(12))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .frame(width: 165)
                }
                .padding(.horizontal, 9)
                .padding(.vertical, 5.5)
                .background(
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .fill(BomcadTheme.windowBg)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )

                // Filter chips
                HStack(spacing: 5) {
                    ForEach(ShortageFilter.allCases) { filter in
                        Button(filter.rawValue) {
                            withAnimation(.easeOut(duration: 0.12)) {
                                shortageFilter = filter
                            }
                        }
                        .buttonStyle(GlassChipButtonStyle(isSelected: shortageFilter == filter, compact: true))
                    }
                }
            }

            if filteredShortages.isEmpty {
                HStack(spacing: 10) {
                    Image(systemName: "checkmark.seal.fill")
                        .font(.system(size: 18))
                        .foregroundStyle(Self.colorOnShelf)
                    Text("No \(shortageFilter == .all ? "items" : shortageFilter.rawValue.lowercased() + " lines") for Unit \(selectedHorizon).")
                        .font(BomcadTheme.body(13))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.windowBg.opacity(0.6))
                )
            } else {
                VStack(spacing: 0) {
                    shortageTableHeader
                    Rectangle()
                        .fill(BomcadTheme.hairline)
                        .frame(height: 1)

                    LazyVStack(spacing: 0) {
                        ForEach(Array(filteredShortages.enumerated()), id: \.element.id) { idx, row in
                            shortageTableRow(row)
                            if idx + 1 < filteredShortages.count {
                                Rectangle()
                                    .fill(BomcadTheme.hairline)
                                    .frame(height: 1)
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

    private var shortageTableHeader: some View {
        HStack(spacing: 10) {
            Text("RESOURCE")
                .frame(maxWidth: .infinity, alignment: .leading)
            Text("UNIT")
                .frame(width: 48, alignment: .center)
            Text("NEED")
                .frame(width: 66, alignment: .trailing)
            Text("ON SHELF")
                .frame(width: 72, alignment: .trailing)
            Text("INCOMING")
                .frame(width: 72, alignment: .trailing)
            Text("SHORTFALL")
                .frame(width: 78, alignment: .trailing)
            Text("SUGGESTED LOT")
                .frame(width: 170, alignment: .leading)
            Text("EST. COST")
                .frame(width: 84, alignment: .trailing)
            Text("ACTION")
                .frame(width: 98, alignment: .trailing)
        }
        .font(BomcadTheme.mono(10, weight: .semibold))
        .foregroundStyle(BomcadTheme.textTertiary)
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(BomcadTheme.tabBarWell.opacity(0.7))
    }

    private func shortageTableRow(_ row: ShortageRow) -> some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Circle()
                        .fill(shortageStatusColor(row.status))
                        .frame(width: 6.5, height: 6.5)
                    Text(row.name)
                        .font(BomcadTheme.body(12.5, weight: .medium))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .lineLimit(1)

                    if let href = row.href, !href.isEmpty {
                        Button {
                            ExternalAppLauncher.openExternalURL(href)
                        } label: {
                            Image(systemName: "arrow.up.right.square")
                                .font(.system(size: 10.5))
                                .foregroundStyle(BomcadTheme.linkBlue)
                        }
                        .buttonStyle(.plain)
                        .help("Open supplier link")
                    }
                }

                let metaParts = [row.supplier, row.category].filter { !$0.isEmpty }
                if !metaParts.isEmpty {
                    Text(metaParts.joined(separator: " · "))
                        .font(BomcadTheme.body(11))
                        .foregroundStyle(BomcadTheme.textTertiary)
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            Text(row.unit)
                .font(BomcadTheme.mono(11))
                .foregroundStyle(BomcadTheme.textTertiary)
                .frame(width: 48, alignment: .center)

            Text(formatQuantity(row.needed))
                .font(BomcadTheme.mono(12))
                .monospacedDigit()
                .foregroundStyle(BomcadTheme.textPrimary)
                .frame(width: 66, alignment: .trailing)

            Text(row.available.map(formatQuantity) ?? "—")
                .font(BomcadTheme.mono(12))
                .monospacedDigit()
                .foregroundStyle(row.available == nil ? BomcadTheme.textTertiary : BomcadTheme.textSecondary)
                .frame(width: 72, alignment: .trailing)

            Text(row.incoming > 0 ? "+\(formatQuantity(row.incoming))" : "—")
                .font(BomcadTheme.mono(12))
                .monospacedDigit()
                .foregroundStyle(row.incoming > 0 ? Self.colorIncoming : BomcadTheme.textTertiary)
                .frame(width: 72, alignment: .trailing)

            Text(row.shortfall.map { $0 > 0 ? formatQuantity($0) : "0" } ?? "—")
                .font(BomcadTheme.mono(12, weight: .semibold))
                .monospacedDigit()
                .foregroundStyle((row.shortfall ?? 0) > 0 ? Self.colorShort : BomcadTheme.textTertiary)
                .frame(width: 78, alignment: .trailing)

            Text(formatPackages(row.packages))
                .font(BomcadTheme.body(11.5))
                .monospacedDigit()
                .foregroundStyle(row.packages.isEmpty ? BomcadTheme.textTertiary : BomcadTheme.textSecondary)
                .lineLimit(2)
                .frame(width: 170, alignment: .leading)

            Text(row.estimatedCostUsd.map { formatUSD($0) } ?? "—")
                .font(BomcadTheme.mono(12, weight: .medium))
                .monospacedDigit()
                .foregroundStyle(row.estimatedCostUsd != nil ? BomcadTheme.textPrimary : BomcadTheme.textTertiary)
                .frame(width: 84, alignment: .trailing)

            Button {
                receiveSheetRow = row
            } label: {
                Label("Receive", systemImage: "plus")
                    .lineLimit(1)
            }
            .buttonStyle(GlassChipButtonStyle(accentTint: Self.colorOnShelf, compact: true))
            .fixedSize(horizontal: true, vertical: false)
            .frame(width: 98, alignment: .trailing)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
    }

    private func shortageStatusColor(_ status: String) -> Color {
        switch status.lowercased() {
        case "short": return Self.colorShort
        case "incoming": return Self.colorIncoming
        case "estimate", "estimated": return Self.colorEstimate
        case "stock", "covered", "ok": return Self.colorOnShelf
        default: return Self.colorUnknown
        }
    }

    private func formatPackages(_ packages: [PurchasePackChoice]) -> String {
        guard !packages.isEmpty else { return "—" }
        return packages.prefix(2).map { p in
            let lbl = p.label.isEmpty ? "\(formatQuantity(p.quantity)) pack" : p.label
            return "\(p.count)× \(lbl)"
        }.joined(separator: ", ")
    }

    // MARK: - Collapsible Breakdown Tabs

    private var collapsibleBreakdownSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 10) {
                Button {
                    withAnimation(.easeOut(duration: 0.16)) {
                        breakdownExpanded.toggle()
                    }
                } label: {
                    HStack(spacing: 7) {
                        Image(systemName: breakdownExpanded ? "chevron.down" : "chevron.right")
                            .font(.system(size: 11, weight: .bold))
                            .foregroundStyle(BomcadTheme.textSecondary)
                        Text("Cost Breakdown & Recovery")
                            .font(BomcadTheme.display(16, weight: .semibold))
                            .foregroundStyle(BomcadTheme.textPrimary)
                    }
                }
                .buttonStyle(.plain)

                Spacer()

                HStack(spacing: 4) {
                    breakdownTabButton(.categories, title: "Categories (\(dashboard.categories.count))")
                    breakdownTabButton(.labor, title: "Labor (\(dashboard.laborCategories.count))")
                    breakdownTabButton(.machineTime, title: "Machine Time")
                    breakdownTabButton(.investmentRecovery, title: "Investment Recovery")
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
            }

            if breakdownExpanded {
                switch activeBreakdownTab {
                case .categories:
                    categoriesBreakdownView
                case .labor:
                    laborBreakdownView
                case .machineTime:
                    machineTimeBreakdownView
                case .investmentRecovery:
                    investmentRecoveryView
                }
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

    private func breakdownTabButton(_ tab: BreakdownTab, title: String) -> some View {
        Button {
            withAnimation(.easeOut(duration: 0.14)) {
                activeBreakdownTab = tab
                breakdownExpanded = true
            }
        } label: {
            Text(title)
                .monospacedDigit()
        }
        .buttonStyle(GlassChipButtonStyle(isSelected: activeBreakdownTab == tab, compact: true))
    }

    // MARK: Categories Horizontal Bar Chart + Expandable Lines

    private var categoriesBreakdownView: some View {
        let sortedCats = dashboard.categories.sorted { $0.sumUsd > $1.sumUsd }
        let maxSum = max(1.0, sortedCats.first?.sumUsd ?? 1.0)

        return Group {
            if sortedCats.isEmpty {
                Text("No cost categories loaded.")
                    .font(BomcadTheme.body(13))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(12)
            } else {
                VStack(spacing: 8) {
                    ForEach(sortedCats) { cat in
                        let isExpanded = expandedCategoryIds.contains(cat.id)
                        VStack(spacing: 0) {
                            Button {
                                withAnimation(.easeOut(duration: 0.14)) {
                                    if isExpanded {
                                        expandedCategoryIds.remove(cat.id)
                                    } else {
                                        expandedCategoryIds.insert(cat.id)
                                    }
                                }
                            } label: {
                                HStack(spacing: 12) {
                                    Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                                        .font(.system(size: 10, weight: .bold))
                                        .foregroundStyle(BomcadTheme.textTertiary)
                                        .frame(width: 14)

                                    Text(cat.name)
                                        .font(BomcadTheme.body(13, weight: .medium))
                                        .foregroundStyle(BomcadTheme.textPrimary)
                                        .frame(width: 220, alignment: .leading)
                                        .lineLimit(1)

                                    GeometryReader { geo in
                                        let ratio = min(1.0, max(0.02, cat.sumUsd / maxSum))
                                        ZStack(alignment: .leading) {
                                            RoundedRectangle(cornerRadius: 4, style: .continuous)
                                                .fill(BomcadTheme.tabBarWell)
                                            RoundedRectangle(cornerRadius: 4, style: .continuous)
                                                .fill(BomcadTheme.accent.opacity(0.85))
                                                .frame(width: geo.size.width * ratio)
                                        }
                                    }
                                    .frame(height: 10)

                                    Text("\(cat.parts.count) items")
                                        .font(BomcadTheme.mono(11))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textTertiary)
                                        .frame(width: 68, alignment: .trailing)

                                    Text(String(format: "%.1f%%", cat.sharePct))
                                        .font(BomcadTheme.mono(11.5))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textSecondary)
                                        .frame(width: 52, alignment: .trailing)

                                    Text(formatUSD(cat.sumUsd))
                                        .font(BomcadTheme.mono(12.5, weight: .semibold))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textPrimary)
                                        .frame(width: 88, alignment: .trailing)
                                }
                                .padding(.horizontal, 12)
                                .padding(.vertical, 9)
                            }
                            .buttonStyle(.plain)

                            if isExpanded && !cat.parts.isEmpty {
                                Rectangle()
                                    .fill(BomcadTheme.hairline)
                                    .frame(height: 1)

                                VStack(spacing: 0) {
                                    ForEach(cat.parts) { part in
                                        HStack(spacing: 12) {
                                            Text(part.name)
                                                .font(BomcadTheme.body(12))
                                                .foregroundStyle(BomcadTheme.textSecondary)
                                                .lineLimit(1)
                                            Spacer()
                                            Text(part.rawQty.isEmpty ? formatQuantity(part.qty) : part.rawQty)
                                                .font(BomcadTheme.mono(11))
                                                .monospacedDigit()
                                                .foregroundStyle(BomcadTheme.textTertiary)
                                            Text(part.costUsd.map { formatUSD($0) } ?? "Unpriced")
                                                .font(BomcadTheme.mono(11.5, weight: .medium))
                                                .monospacedDigit()
                                                .foregroundStyle(part.costUsd == nil ? BomcadTheme.warnAmber : BomcadTheme.textPrimary)
                                                .frame(width: 84, alignment: .trailing)
                                        }
                                        .padding(.horizontal, 36)
                                        .padding(.vertical, 6)
                                    }
                                }
                                .padding(.vertical, 4)
                                .background(BomcadTheme.tabBarWell.opacity(0.55))
                            }
                        }
                        .background(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .fill(BomcadTheme.cardBg)
                        )
                        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                        )
                    }
                }
            }
        }
    }

    // MARK: Labor Breakdown

    private var laborBreakdownView: some View {
        let maxMinutes = max(1.0, dashboard.laborCategories.map(\.minutes).max() ?? 1.0)
        return Group {
            if dashboard.laborCategories.isEmpty {
                Text("No labor operations recorded in this project.")
                    .font(BomcadTheme.body(13))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(12)
            } else {
                VStack(spacing: 8) {
                    ForEach(dashboard.laborCategories) { cat in
                        let isExpanded = expandedLaborIds.contains(cat.id)
                        VStack(spacing: 0) {
                            Button {
                                withAnimation(.easeOut(duration: 0.14)) {
                                    if isExpanded {
                                        expandedLaborIds.remove(cat.id)
                                    } else {
                                        expandedLaborIds.insert(cat.id)
                                    }
                                }
                            } label: {
                                HStack(spacing: 12) {
                                    Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                                        .font(.system(size: 10, weight: .bold))
                                        .foregroundStyle(BomcadTheme.textTertiary)
                                        .frame(width: 14)

                                    MonospaceBadge("§\(cat.section)", tint: BomcadTheme.textSecondary, fontSize: 10)

                                    Text(cat.name)
                                        .font(BomcadTheme.body(13, weight: .medium))
                                        .foregroundStyle(BomcadTheme.textPrimary)
                                        .frame(width: 210, alignment: .leading)
                                        .lineLimit(1)

                                    GeometryReader { geo in
                                        let ratio = min(1.0, max(0.02, cat.minutes / maxMinutes))
                                        ZStack(alignment: .leading) {
                                            RoundedRectangle(cornerRadius: 4, style: .continuous)
                                                .fill(BomcadTheme.tabBarWell)
                                            RoundedRectangle(cornerRadius: 4, style: .continuous)
                                                .fill(Self.colorIncoming.opacity(0.82))
                                                .frame(width: geo.size.width * ratio)
                                        }
                                    }
                                    .frame(height: 10)

                                    Text(formatDuration(cat.minutes * 60.0))
                                        .font(BomcadTheme.mono(12))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textSecondary)
                                        .frame(width: 78, alignment: .trailing)

                                    Text(formatUSD(cat.costUsd))
                                        .font(BomcadTheme.mono(12.5, weight: .semibold))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textPrimary)
                                        .frame(width: 84, alignment: .trailing)
                                }
                                .padding(.horizontal, 12)
                                .padding(.vertical, 9)
                            }
                            .buttonStyle(.plain)

                            if isExpanded && !cat.ops.isEmpty {
                                Rectangle()
                                    .fill(BomcadTheme.hairline)
                                    .frame(height: 1)

                                VStack(spacing: 0) {
                                    ForEach(cat.ops) { op in
                                        HStack(spacing: 12) {
                                            Text(op.name)
                                                .font(BomcadTheme.body(12))
                                                .foregroundStyle(BomcadTheme.textSecondary)
                                            if !op.cards.isEmpty {
                                                MonospaceBadge(op.cards, tint: BomcadTheme.textTertiary, fontSize: 9.5)
                                            }
                                            Spacer()
                                            Text(formatDuration(op.minutes * 60.0))
                                                .font(BomcadTheme.mono(11.5))
                                                .monospacedDigit()
                                                .foregroundStyle(BomcadTheme.textTertiary)
                                                .frame(width: 72, alignment: .trailing)
                                            Text(formatUSD(op.costUsd))
                                                .font(BomcadTheme.mono(11.5, weight: .medium))
                                                .monospacedDigit()
                                                .foregroundStyle(BomcadTheme.textPrimary)
                                                .frame(width: 80, alignment: .trailing)
                                        }
                                        .padding(.horizontal, 36)
                                        .padding(.vertical, 6)
                                    }
                                }
                                .padding(.vertical, 4)
                                .background(BomcadTheme.tabBarWell.opacity(0.55))
                            }
                        }
                        .background(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .fill(BomcadTheme.cardBg)
                        )
                        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                        )
                    }
                }
            }
        }
    }

    // MARK: Machine Time Breakdown

    private var machineTimeBreakdownView: some View {
        let maxHours = max(0.1, dashboard.machineProcesses.map(\.hours).max() ?? 1.0)
        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 12) {
                machineStatPill(label: "Total Print Hours", value: String(format: "%.1f h", dashboard.printHours))
                machineStatPill(label: "Wall-Clock Time", value: String(format: "%.1f h", dashboard.printWallHours))
                machineStatPill(label: "Printers", value: "\(dashboard.printers)")
                machineStatPill(label: "Turn Days", value: String(format: "%.1f d", dashboard.turnDays))
                machineStatPill(label: "Annual Capacity", value: "\(dashboard.unitsPerYear) units/yr")
            }

            if dashboard.machineProcesses.isEmpty {
                Text("No itemized machine process rows loaded.")
                    .font(BomcadTheme.body(12.5))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(10)
            } else {
                VStack(spacing: 6) {
                    ForEach(dashboard.machineProcesses) { proc in
                        HStack(spacing: 12) {
                            MonospaceBadge(proc.machine.isEmpty ? "Machine" : proc.machine, tint: Self.colorEstimate, fontSize: 10)
                                .frame(width: 110, alignment: .leading)

                            Text(proc.name)
                                .font(BomcadTheme.body(12.5, weight: .medium))
                                .foregroundStyle(BomcadTheme.textPrimary)
                                .frame(width: 240, alignment: .leading)
                                .lineLimit(1)

                            GeometryReader { geo in
                                let ratio = min(1.0, max(0.02, proc.hours / maxHours))
                                ZStack(alignment: .leading) {
                                    RoundedRectangle(cornerRadius: 4, style: .continuous)
                                        .fill(BomcadTheme.tabBarWell)
                                    RoundedRectangle(cornerRadius: 4, style: .continuous)
                                        .fill(Self.colorEstimate.opacity(0.85))
                                        .frame(width: geo.size.width * ratio)
                                }
                            }
                            .frame(height: 9)

                            Text(String(format: "%.1f h", proc.hours))
                                .font(BomcadTheme.mono(12, weight: .semibold))
                                .monospacedDigit()
                                .foregroundStyle(BomcadTheme.textPrimary)
                                .frame(width: 70, alignment: .trailing)
                        }
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                        .background(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .fill(BomcadTheme.cardBg)
                        )
                    }
                }
            }
        }
    }

    private func machineStatPill(label: String, value: String) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(label)
                .font(BomcadTheme.mono(9.5, weight: .semibold))
                .foregroundStyle(BomcadTheme.textTertiary)
            Text(value)
                .font(BomcadTheme.mono(14, weight: .bold))
                .monospacedDigit()
                .foregroundStyle(BomcadTheme.textPrimary)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .fill(BomcadTheme.cardBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    // MARK: Investment Recovery Interactive Panel

    private var investmentRecoveryView: some View {
        let investment = dashboard.investmentTotalUsd
            ?? (dashboard.investmentRows.isEmpty ? 80_000 : dashboard.investmentRows.reduce(0) { $0 + $1.costUsd })
        let activePrice = recoverySalePrice > 0 ? recoverySalePrice : (dashboard.salePriceUsd > 0 ? dashboard.salePriceUsd : 4495)
        let contribution = activePrice - dashboard.unitCostUsd
        let targetCount = Int(recoveryTargetUnits.rounded())
        let breakEvenUnits: Int? = contribution > 0 ? Int(ceil(investment / contribution)) : nil
        let netAtTarget = (Double(targetCount) * contribution) - investment
        let perUnitRecovery = targetCount > 0 ? investment / Double(targetCount) : 0

        return VStack(alignment: .leading, spacing: 16) {
            HStack(alignment: .top, spacing: 18) {
                // Interactive sliders & numbers
                VStack(alignment: .leading, spacing: 14) {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Target Production Run")
                                .font(BomcadTheme.body(12.5, weight: .semibold))
                                .foregroundStyle(BomcadTheme.textPrimary)
                            Spacer()
                            MonospaceBadge("\(targetCount) units", tint: BomcadTheme.accent, filled: true, fontSize: 11.5)
                        }
                        Slider(value: $recoveryTargetUnits, in: 1...50, step: 1)
                            .tint(BomcadTheme.accent)
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Target Sale Price")
                                .font(BomcadTheme.body(12.5, weight: .semibold))
                                .foregroundStyle(BomcadTheme.textPrimary)
                            Spacer()
                            HStack(spacing: 6) {
                                Button {
                                    recoverySalePrice = max(500, activePrice - 250)
                                } label: {
                                    Image(systemName: "minus")
                                }
                                .buttonStyle(GlassChipButtonStyle(compact: true))

                                Text(formatUSD(activePrice, decimals: 0))
                                    .font(BomcadTheme.mono(13.5, weight: .bold))
                                    .monospacedDigit()
                                    .foregroundStyle(BomcadTheme.textPrimary)
                                    .frame(minWidth: 74)

                                Button {
                                    recoverySalePrice = activePrice + 250
                                } label: {
                                    Image(systemName: "plus")
                                }
                                .buttonStyle(GlassChipButtonStyle(compact: true))
                            }
                        }
                        Slider(value: $recoverySalePrice, in: 1000...12000, step: 50)
                            .tint(Self.colorOnShelf)
                    }

                    // Key computed recovery metrics
                    LazyVGrid(columns: [GridItem(.flexible()), GridItem(.flexible())], spacing: 10) {
                        recoveryMetricBox(
                            label: "CONTRIBUTION / UNIT",
                            value: formatUSD(contribution),
                            tint: contribution > 0 ? Self.colorOnShelf : BomcadTheme.errorRed
                        )
                        recoveryMetricBox(
                            label: "BREAK-EVEN POINT",
                            value: breakEvenUnits.map { "\($0) units" } ?? "N/A",
                            tint: BomcadTheme.accent
                        )
                        recoveryMetricBox(
                            label: "RECOVERY / UNIT (\(targetCount)u)",
                            value: formatUSD(perUnitRecovery),
                            tint: BomcadTheme.textPrimary
                        )
                        recoveryMetricBox(
                            label: "NET AFTER \(targetCount) UNITS",
                            value: formatUSD(netAtTarget, decimals: 0),
                            tint: netAtTarget >= 0 ? Self.colorOnShelf : BomcadTheme.warnAmber
                        )
                    }
                }
                .padding(16)
                .frame(maxWidth: .infinity)
                .background(
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .fill(BomcadTheme.cardBg)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )

                // Investment schedule & break-even progress chart
                VStack(alignment: .leading, spacing: 12) {
                    HStack {
                        Text("Upfront Investment")
                            .font(BomcadTheme.body(13, weight: .semibold))
                            .foregroundStyle(BomcadTheme.textPrimary)
                        Spacer()
                        Text(formatUSD(investment, decimals: 0))
                            .font(BomcadTheme.mono(14, weight: .bold))
                            .monospacedDigit()
                            .foregroundStyle(BomcadTheme.textPrimary)
                    }

                    if !dashboard.investmentRows.isEmpty {
                        VStack(spacing: 6) {
                            ForEach(dashboard.investmentRows) { row in
                                HStack {
                                    Text(row.name)
                                        .font(BomcadTheme.body(12))
                                        .foregroundStyle(BomcadTheme.textSecondary)
                                    Spacer()
                                    Text(formatUSD(row.costUsd, decimals: 0))
                                        .font(BomcadTheme.mono(11.5))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textPrimary)
                                }
                            }
                        }
                    }

                    // Visual cumulative contribution bar vs investment
                    let coveredRatio = investment > 0 ? min(1.0, max(0.0, (Double(targetCount) * max(0, contribution)) / investment)) : 1.0
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Investment recovered at \(targetCount) units")
                                .font(BomcadTheme.body(11.5))
                                .foregroundStyle(BomcadTheme.textSecondary)
                            Spacer()
                            Text("\(Int((coveredRatio * 100).rounded()))%")
                                .font(BomcadTheme.mono(11.5, weight: .bold))
                                .monospacedDigit()
                                .foregroundStyle(coveredRatio >= 1.0 ? Self.colorOnShelf : BomcadTheme.accent)
                        }

                        GeometryReader { geo in
                            ZStack(alignment: .leading) {
                                RoundedRectangle(cornerRadius: 5, style: .continuous)
                                    .fill(BomcadTheme.tabBarWell)
                                RoundedRectangle(cornerRadius: 5, style: .continuous)
                                    .fill(coveredRatio >= 1.0 ? Self.colorOnShelf : BomcadTheme.accent)
                                    .frame(width: geo.size.width * coveredRatio)
                            }
                        }
                        .frame(height: 12)

                        if let low = dashboard.breakEvenLow, let high = dashboard.breakEvenHigh {
                            Text("Model range: \(low)–\(high) units to break even")
                                .font(BomcadTheme.mono(10.5))
                                .monospacedDigit()
                                .foregroundStyle(BomcadTheme.textTertiary)
                        }
                    }
                    .padding(.top, 4)
                }
                .padding(16)
                .frame(maxWidth: .infinity)
                .background(
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .fill(BomcadTheme.cardBg)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
            }
        }
    }

    private func recoveryMetricBox(label: String, value: String, tint: Color) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(label)
                .font(BomcadTheme.mono(9.5, weight: .semibold))
                .foregroundStyle(BomcadTheme.textTertiary)
            Text(value)
                .font(BomcadTheme.mono(15, weight: .bold))
                .monospacedDigit()
                .foregroundStyle(tint)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 7, style: .continuous)
                .fill(BomcadTheme.windowBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 7, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    // MARK: - Formatting

    private func formatQuantity(_ val: Double) -> String {
        if abs(val.rounded() - val) < 0.005 {
            return String(format: "%.0f", val)
        }
        return String(format: "%.2f", val)
    }
}

// MARK: - Quick Receive Sheet (Inline on Shortage Row)

private struct CostQuickReceiveSheet: View {
    let row: ShortageRow
    let store: AppStore
    @Environment(\.dismiss) private var dismiss

    @State private var quantityText: String
    @State private var note: String = ""
    @State private var errorMessage: String?

    init(row: ShortageRow, store: AppStore) {
        self.row = row
        self.store = store
        let suggested = max(1.0, row.shortfall ?? row.needed)
        let formatted = abs(suggested.rounded() - suggested) < 0.005
            ? String(format: "%.0f", suggested)
            : String(format: "%.2f", suggested)
        self._quantityText = State(initialValue: formatted)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Receive Arriving Stock")
                        .font(BomcadTheme.display(17, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                    Text(row.name)
                        .font(BomcadTheme.body(12.5))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }
                Spacer()
                MonospaceBadge(row.resourceId.isEmpty ? row.unit : row.resourceId, tint: BomcadTheme.accent)
            }

            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(height: 1)

            VStack(alignment: .leading, spacing: 6) {
                Text("QUANTITY RECEIVED (\(row.unit.uppercased()))")
                    .font(BomcadTheme.mono(10.5, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                TextField("Quantity", text: $quantityText)
                    .textFieldStyle(.plain)
                    .font(BomcadTheme.mono(15, weight: .semibold))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .padding(10)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(BomcadTheme.windowBg)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1)
                    )
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("NOTE (OPTIONAL)")
                    .font(BomcadTheme.mono(10.5, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                TextField("Supplier invoice, lot #, or shelf bin…", text: $note)
                    .textFieldStyle(.plain)
                    .font(BomcadTheme.body(13))
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .padding(10)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(BomcadTheme.windowBg)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                    )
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
                    Label("Record Receipt", systemImage: "checkmark")
                }
                .buttonStyle(OrangePrimaryButtonStyle())
            }
        }
        .padding(22)
        .frame(width: 440)
        .background(BomcadTheme.sidebarBg)
    }

    private func submit() {
        guard let qty = Double(quantityText.trimmingCharacters(in: .whitespacesAndNewlines)),
              qty.isFinite, qty > 0 else {
            errorMessage = "Enter a valid positive quantity."
            return
        }
        let result = store.recordStockEvent(
            kind: "receipt",
            materialId: row.resourceId.isEmpty ? nil : nil,
            resourceId: row.resourceId,
            quantity: qty,
            finish: nil,
            note: note.trimmingCharacters(in: .whitespacesAndNewlines)
        )
        if result != nil {
            dismiss()
        } else {
            errorMessage = "Could not record receipt. Check stock.json write access."
        }
    }
}
