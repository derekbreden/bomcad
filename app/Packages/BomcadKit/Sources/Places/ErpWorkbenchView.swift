import AppKit
import Design
import Engine
import Observation
import SwiftUI

/// The four live Horizon 4 Enterprise ERP workspaces inside the native Mac workbench.
public enum ErpSection: String, CaseIterable, Identifiable, Sendable {
    case overview
    case configurator
    case ledgerMrp
    case auditCompliance

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .overview: "Overview & Entities"
        case .configurator: "3D Variant CPQ"
        case .ledgerMrp: "Ledger & MRP (MD04)"
        case .auditCompliance: "SAP Audit & Compliance"
        }
    }

    public var shortTitle: String {
        switch self {
        case .overview: "Overview"
        case .configurator: "3D CPQ"
        case .ledgerMrp: "Ledger & MRP"
        case .auditCompliance: "Audit & Tax"
        }
    }

    public var systemImage: String {
        switch self {
        case .overview: "building.2"
        case .configurator: "cube.transparent"
        case .ledgerMrp: "chart.bar.doc.horizontal"
        case .auditCompliance: "checkmark.shield"
        }
    }
}

/// Live state for the Enterprise ERP workbench, driven entirely by `erp.*` FFI ops.
@MainActor
@Observable
public final class ErpWorkbenchModel {
    public let workspacePath: String
    @ObservationIgnored public var requests: Requests

    public var section: ErpSection = .overview

    public private(set) var overview: Loadable<ErpOverview> = .loading
    public private(set) var ledger: Loadable<ErpLedgerReport> = .loading
    public private(set) var mrp: Loadable<ErpMrpReport> = .loading
    public private(set) var audit: Loadable<ErpAuditReport> = .loading

    // 3D Variant CPQ state
    public private(set) var families: Loadable<[ErpProductFamily]> = .loading
    public var selectedFamilyId: String = "VT-MCR"
    public var selections: [String: JSONValue] = [:]
    public private(set) var configuration: Loadable<ErpConfigureResult>? = nil
    public private(set) var isConfiguring = false

    // Sub-selections for Ledger, MRP, and Audit filters
    public var selectedCompany: String?
    public var selectedMd04Part: String?
    public var auditSeverityFilter: String = "all"

    // Browser Workbench launcher feedback
    public var browserLaunchNotice: (url: URL, command: String)?

    public init(workspacePath: String, requests: Requests) {
        self.workspacePath = workspacePath
        self.requests = requests
    }

    public var selectedFamily: ErpProductFamily? {
        families.value?.first { $0.familyId == selectedFamilyId } ?? families.value?.first
    }

    public var activeCompanyLedger: ErpLedgerReport.CompanyLedger? {
        guard let list = ledger.value?.companies, !list.isEmpty else { return nil }
        if let selectedCompany, let match = list.first(where: { $0.company == selectedCompany }) {
            return match
        }
        return list.first
    }

    public var activeMd04List: ErpMrpReport.Md04List? {
        guard let list = mrp.value?.md04Lists, !list.isEmpty else { return nil }
        if let selectedMd04Part, let match = list.first(where: { $0.id == selectedMd04Part }) {
            return match
        }
        return list.first
    }

    public var filteredSapAnomalies: [ErpAuditReport.SapAudit.Anomaly] {
        guard let list = audit.value?.sap.anomalies else { return [] }
        if auditSeverityFilter == "all" { return list }
        return list.filter { $0.severity.caseInsensitiveCompare(auditSeverityFilter) == .orderedSame }
    }

    // MARK: - Live FFI Loaders

    public func loadCurrentSection(refresh: Bool = false) async {
        switch section {
        case .overview:
            await loadOverview(refresh: refresh)
        case .configurator:
            await loadFamiliesIfNeeded(force: refresh)
        case .ledgerMrp:
            async let l: Void = loadLedger(refresh: refresh)
            async let m: Void = loadMrp()
            _ = await (l, m)
        case .auditCompliance:
            await loadAudit()
        }
    }

    public func loadOverview(refresh: Bool = false) async {
        if refresh || overview.value == nil { overview = .loading }
        do {
            var args: [String: JSONValue] = ["workspace": .string(workspacePath)]
            if refresh { args["refresh"] = .bool(true) }
            let reply: ErpOverview = try await requests.call("erp.overview", args)
            overview = .loaded(reply)
        } catch is CancellationError {
        } catch {
            overview = .failed(EngineError(error))
        }
    }

    public func loadLedger(refresh: Bool = false) async {
        if refresh || ledger.value == nil { ledger = .loading }
        do {
            var args: [String: JSONValue] = ["workspace": .string(workspacePath)]
            if refresh { args["refresh"] = .bool(true) }
            let reply: ErpLedgerReport = try await requests.call("erp.ledger", args)
            ledger = .loaded(reply)
            if selectedCompany == nil || !reply.companies.contains(where: { $0.company == selectedCompany }) {
                selectedCompany = reply.companies.first?.company
            }
        } catch is CancellationError {
        } catch {
            ledger = .failed(EngineError(error))
        }
    }

    public func loadMrp() async {
        if mrp.value == nil { mrp = .loading }
        do {
            let reply: ErpMrpReport = try await requests.call("erp.mrp", ["workspace": .string(workspacePath)])
            mrp = .loaded(reply)
            if selectedMd04Part == nil || !reply.md04Lists.contains(where: { $0.id == selectedMd04Part }) {
                selectedMd04Part = reply.md04Lists.first?.id
            }
        } catch is CancellationError {
        } catch {
            mrp = .failed(EngineError(error))
        }
    }

    public func loadAudit() async {
        if audit.value == nil { audit = .loading }
        do {
            let reply: ErpAuditReport = try await requests.call("erp.audit", ["workspace": .string(workspacePath)])
            audit = .loaded(reply)
        } catch is CancellationError {
        } catch {
            audit = .failed(EngineError(error))
        }
    }

    public func loadFamiliesIfNeeded(force: Bool = false) async {
        if !force, let existing = families.value, !existing.isEmpty {
            if configuration == nil { await runConfigure() }
            return
        }
        families = .loading
        do {
            let reply: ErpFamiliesReply = try await requests.call("erp.families")
            families = .loaded(reply.families)
            if let family = reply.families.first(where: { $0.familyId == selectedFamilyId }) ?? reply.families.first {
                selectedFamilyId = family.familyId
                if selections.isEmpty {
                    applyInitialSelections(for: family)
                }
                await runConfigure()
            }
        } catch is CancellationError {
        } catch {
            families = .failed(EngineError(error))
        }
    }

    public func selectFamily(_ familyId: String) async {
        selectedFamilyId = familyId
        if let family = families.value?.first(where: { $0.familyId == familyId }) {
            applyInitialSelections(for: family)
            await runConfigure()
        }
    }

    public func applyPreset(_ preset: ErpProductFamily.Preset) async {
        selections = preset.selections
        await runConfigure()
    }

    public func updateSelection(_ name: String, value: JSONValue) async {
        selections[name] = value
        await runConfigure()
    }

    public func runConfigure() async {
        guard !selections.isEmpty else { return }
        isConfiguring = true
        defer { isConfiguring = false }
        do {
            let reply: ErpConfigureResult = try await requests.call(
                "erp.configure",
                [
                    "family_id": .string(selectedFamilyId),
                    "selections": .object(selections),
                    "workspace": .string(workspacePath),
                ]
            )
            configuration = .loaded(reply)
        } catch is CancellationError {
        } catch {
            configuration = .failed(EngineError(error))
        }
    }

    /// Builds the `ViewSpec` that opens a configured `.mesh` file directly on the Mac 3D stage.
    public static func stageViewSpec(for result: ErpConfigureResult) -> ViewSpec? {
        guard let meshPath = result.meshPath, !meshPath.isEmpty else { return nil }
        let tag = result.status == .verified ? "Verified" : "3D Clash"
        return ViewSpec(
            view: "3d",
            name: "\(result.familyId) · \(tag)",
            options: ["file": .string(meshPath)]
        )
    }

    private func applyInitialSelections(for family: ErpProductFamily) {
        if let firstPreset = family.presets.first {
            selections = firstPreset.selections
            return
        }
        var defaults: [String: JSONValue] = [:]
        for def in family.characteristics {
            if let d = def.default {
                defaults[def.name] = d
            } else if let first = def.options?.first {
                defaults[def.name] = first
            } else if let minVal = def.min {
                defaults[def.name] = minVal
            }
        }
        selections = defaults
    }
}

// MARK: - Enterprise ERP Workbench View

/// First-class native macOS Horizon 4 Enterprise ERP workbench view.
public struct ErpWorkbenchView: View {
    private let tab: TabModel
    @State private var model: ErpWorkbenchModel
    @Environment(\.requests) private var environmentRequests

    public init(tab: TabModel) {
        self.tab = tab
        _model = State(
            initialValue: ErpWorkbenchModel(
                workspacePath: tab.project.root,
                requests: .engine(tab.engine)
            ))
    }

    public var body: some View {
        @Bindable var model = model
        VStack(spacing: 0) {
            headerBar
            Divider()
            sectionBody
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .task(id: tab.id) {
            model.requests = environmentRequests ?? .engine(tab.engine)
            await model.loadCurrentSection()
        }
        .task(id: model.section) {
            model.requests = environmentRequests ?? .engine(tab.engine)
            await model.loadCurrentSection()
        }
        .onProjectChanged(tab) {
            await model.loadCurrentSection(refresh: true)
        }
        .sheet(
            isPresented: Binding(
                get: { model.browserLaunchNotice != nil },
                set: { if !$0 { model.browserLaunchNotice = nil } }
            )
        ) {
            if let notice = model.browserLaunchNotice {
                BrowserLaunchSheet(url: notice.url, command: notice.command) {
                    model.browserLaunchNotice = nil
                }
            }
        }
    }

    private var headerBar: some View {
        @Bindable var model = model
        return HStack(spacing: Spacing.m) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: Spacing.s) {
                    Text("Enterprise ERP")
                        .titleRole()
                    if let ov = model.overview.value {
                        BadgePill(ov.modeDisplayName, tint: Palette.marine)
                    }
                }
                Text(model.overview.value?.workspaceName ?? tab.project.name)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }

            Spacer(minLength: Spacing.s)

            Picker("ERP Section", selection: $model.section) {
                ForEach(ErpSection.allCases) { sec in
                    Label(sec.shortTitle, systemImage: sec.systemImage).tag(sec)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(maxWidth: 480)

            Button {
                Task { await model.loadCurrentSection(refresh: true) }
            } label: {
                Label("Refresh", systemImage: "arrow.clockwise")
            }
            .labelStyle(.iconOnly)
            .help("Refresh live ERP state from the engine")

            Button {
                Task {
                    let outcome = await ErpBrowserLauncher.openWorkbench(workspace: tab.project.root)
                    if case .needsManualLaunch(let url, let cmd) = outcome {
                        model.browserLaunchNotice = (url, cmd)
                    }
                }
            } label: {
                Label("Open Browser Workbench", systemImage: "globe")
            }
            .help("Start or connect to bomcad serve and open the browser ERP workbench")
        }
        .padding(.horizontal, Spacing.l)
        .padding(.vertical, Spacing.m)
        .background(.bar)
    }

    @ViewBuilder private var sectionBody: some View {
        switch model.section {
        case .overview:
            OverviewSectionView(model: model)
        case .configurator:
            ConfiguratorSectionView(tab: tab, model: model)
        case .ledgerMrp:
            LedgerMrpSectionView(model: model)
        case .auditCompliance:
            AuditComplianceSectionView(model: model)
        }
    }
}

// MARK: - 1. Overview & Entities

private struct OverviewSectionView: View {
    let model: ErpWorkbenchModel

    var body: some View {
        switch model.overview {
        case .loading:
            Waiting("Replaying live ERP events & ledgers…")
        case .failed(let error):
            FailureState("Couldn't load Enterprise ERP overview", error: error) {
                Task { await model.loadOverview(refresh: true) }
            }
        case .loaded(let ov):
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.l) {
                    kpiStrip(ov)
                    entitiesCard(ov)
                    if let cons = ov.consolidation {
                        consolidationCard(cons)
                    }
                    if let hsm = ov.homesodamachine {
                        homesodamachineCard(hsm)
                    }
                }
                .padding(Spacing.l)
            }
        }
    }

    private func kpiStrip(_ ov: ErpOverview) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 185), spacing: Spacing.m)], spacing: Spacing.m) {
            KpiCard(
                title: "Legal Entities",
                value: "\(ov.companies.count)",
                subtitle: "\(ov.plants.count) plants · FY\(ov.fiscalYear)",
                tint: Palette.marine
            )
            KpiCard(
                title: "Event Store",
                value: ov.eventCount.formatted(),
                subtitle: ov.allLedgersReconciled ? "All GL variances 0.00" : "Variance detected",
                tint: ov.allLedgersReconciled ? Palette.pass : Palette.fail
            )
            KpiCard(
                title: "Group Consolidation",
                value: ov.consolidation.map { $0.isBalanced ? "Balanced" : "Unbalanced" } ?? "Single / Unposted",
                subtitle: ov.consolidation.map {
                    "Diff \($0.balanceDifference) \($0.reportingCurrency) · \($0.eliminationsCount) IC elims"
                } ?? "Post multi-entity journals",
                tint: ov.consolidation?.isBalanced == true ? Palette.pass : .secondary
            )
            KpiCard(
                title: "MRP Exceptions",
                value: ov.mrp.map { "\($0.exceptionsCount)" } ?? "—",
                subtitle: ov.mrp.map {
                    "\($0.plannedOrdersCount) planned · \($0.overloadedWorkCenters) overloaded WCs"
                } ?? "No MRP snapshot",
                tint: (ov.mrp?.exceptionsCount ?? 0) > 0 ? Palette.warning : Palette.pass
            )
            KpiCard(
                title: "SAP Shadow Anomalies",
                value: ov.sap.map { "\($0.totalAnomalies)" } ?? "0",
                subtitle: ov.sap.map {
                    "\($0.criticalCount) critical · \($0.rescuePlanCount) rescue plans"
                } ?? "No SAP extracts",
                tint: (ov.sap?.criticalCount ?? 0) > 0 ? Palette.fail : ((ov.sap?.totalAnomalies ?? 0) > 0 ? Palette.warning : Palette.pass)
            )
            KpiCard(
                title: "Statutory Compliance",
                value: ov.compliance.total > 0 ? "\(ov.compliance.passed)/\(ov.compliance.total) Valid" : "0 Artifacts",
                subtitle: ov.compliance.failed == 0 ? "US / DE / MX verified" : "\(ov.compliance.failed) failed validation",
                tint: ov.compliance.failed == 0 ? Palette.pass : Palette.fail
            )
        }
    }

    private func entitiesCard(_ ov: ErpOverview) -> some View {
        ErpCard(title: "Multi-Entity Ledgers & Subledger-to-GL Proof", systemImage: "building.columns") {
            if ov.companies.isEmpty {
                Text("No operational ledger events posted in this folder yet. Open an Enterprise Workspace, a Tier 1 Git ledger project, or switch to 3D Variant CPQ to configure live variants.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                VStack(spacing: 0) {
                    HStack {
                        Text("Entity").frame(width: 72, alignment: .leading)
                        Text("Legal Name").frame(maxWidth: .infinity, alignment: .leading)
                        Text("Origin").frame(width: 118, alignment: .leading)
                        Text("Stock Subledger").frame(width: 120, alignment: .trailing)
                        Text("GL 1300–1390").frame(width: 120, alignment: .trailing)
                        Text("Variance").frame(width: 96, alignment: .trailing)
                        Text("Events").frame(width: 64, alignment: .trailing)
                    }
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .padding(.vertical, Spacing.xs)

                    Divider()

                    ForEach(ov.companies) { co in
                        HStack {
                            HStack(spacing: 4) {
                                Text(co.code).fontWeight(.semibold)
                                Text(co.countryIso2).font(.caption).foregroundStyle(.secondary)
                            }
                            .frame(width: 72, alignment: .leading)

                            Text(co.legalName)
                                .lineLimit(1)
                                .frame(maxWidth: .infinity, alignment: .leading)

                            Text(co.originLabel)
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .frame(width: 118, alignment: .leading)

                            Text("\(co.stockValue) \(co.functionalCurrency)")
                                .numberRole()
                                .frame(width: 120, alignment: .trailing)

                            Text("\(co.glInventoryValue) \(co.functionalCurrency)")
                                .numberRole()
                                .frame(width: 120, alignment: .trailing)

                            HStack(spacing: 4) {
                                Image(systemName: co.isReconciled ? "checkmark.circle.fill" : "xmark.circle.fill")
                                    .foregroundStyle(co.isReconciled ? Palette.pass : Palette.fail)
                                Text(co.glVariance).numberRole()
                            }
                            .frame(width: 96, alignment: .trailing)

                            Text(co.eventCount.formatted())
                                .numberRole()
                                .foregroundStyle(.secondary)
                                .frame(width: 64, alignment: .trailing)
                        }
                        .font(.callout)
                        .padding(.vertical, Spacing.xs + 2)
                        Divider()
                    }
                }
            }
        }
    }

    private func consolidationCard(_ cons: ErpOverview.ConsolidationSummary) -> some View {
        ErpCard(
            title: "Multi-Entity Consolidation (\(cons.reportingCurrency) · \(cons.from) → \(cons.to))",
            systemImage: "scale.3d"
        ) {
            HStack(spacing: Spacing.l) {
                MetricReadout(label: "Revenue", value: "\(cons.totalRevenue) \(cons.reportingCurrency)")
                MetricReadout(label: "Net Income", value: "\(cons.netIncome) \(cons.reportingCurrency)")
                MetricReadout(label: "Assets", value: "\(cons.totalAssets) \(cons.reportingCurrency)")
                MetricReadout(label: "Liabilities", value: "\(cons.totalLiabilities) \(cons.reportingCurrency)")
                MetricReadout(label: "Equity", value: "\(cons.totalEquity) \(cons.reportingCurrency)")
                MetricReadout(label: "CTA (3200)", value: "\(cons.ctaTotal) \(cons.reportingCurrency)")
                MetricReadout(
                    label: "BS Variance",
                    value: cons.balanceDifference,
                    tint: cons.isBalanced ? Palette.pass : Palette.fail
                )
            }
        }
    }

    private func homesodamachineCard(_ hsm: ErpOverview.HsmOverviewSummary) -> some View {
        ErpCard(title: "Real-World Ledger Reconciliation — homesodamachine", systemImage: "checkmark.seal.fill") {
            VStack(alignment: .leading, spacing: Spacing.m) {
                HStack(spacing: Spacing.s) {
                    BadgePill(
                        hsm.isClean ? "Clean · Exact Cent Reconciled" : "\(hsm.discrepancies.count) Discrepancies",
                        tint: hsm.isClean ? Palette.pass : Palette.fail
                    )
                    BadgePill(
                        hsm.bomIsAcyclic ? "Acyclic BOM (depth \(hsm.bomMaxDepth))" : "BOM Cycle",
                        tint: hsm.bomIsAcyclic ? Palette.pass : Palette.fail
                    )
                    BadgePill("Spend Δ \(hsm.purchaseSpendDelta) \(hsm.currency)", tint: hsm.purchaseSpendDelta == "0.00" ? Palette.pass : Palette.fail)
                    Spacer()
                    Text("\(hsm.eventsIngested.formatted()) events ingested")
                        .font(.callout)
                        .numberRole()
                        .foregroundStyle(.secondary)
                }

                LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: Spacing.m)], spacing: Spacing.s) {
                    MetricReadout(label: "Parts Catalog", value: "\(hsm.partsTotal) parts (\(hsm.bomEdges) edges)")
                    MetricReadout(label: "Vendors / Orders", value: "\(hsm.vendorsTotal) / \(hsm.ordersTotal)")
                    MetricReadout(label: "Computed Spend", value: "\(hsm.purchaseSpendComputed) \(hsm.currency)")
                    MetricReadout(label: "Declared Spend", value: "\(hsm.purchaseSpendDeclared) \(hsm.currency)")
                    MetricReadout(label: "Stock Resources", value: "\(hsm.stockResourcesTotal)")
                    MetricReadout(label: "Labor Minutes", value: "\(hsm.laborTotalMinutes) min")
                    MetricReadout(label: "Machine Time", value: "\(hsm.machineTimeDeclaredMinutes) min")
                    MetricReadout(label: "Fitted Checks", value: "\(hsm.fittedChecksTotal)")
                }

                if !hsm.discrepancies.isEmpty {
                    VStack(alignment: .leading, spacing: Spacing.xs) {
                        ForEach(hsm.discrepancies, id: \.self) { line in
                            Label(line, systemImage: "exclamationmark.triangle.fill")
                                .font(.callout)
                                .foregroundStyle(Palette.fail)
                        }
                    }
                }
            }
        }
    }
}

// MARK: - 2. Live 3D Variant CPQ

private struct ConfiguratorSectionView: View {
    let tab: TabModel
    let model: ErpWorkbenchModel

    var body: some View {
        switch model.families {
        case .loading:
            Waiting("Loading configurable product models…")
        case .failed(let error):
            FailureState("Couldn't load product families", error: error) {
                Task { await model.loadFamiliesIfNeeded(force: true) }
            }
        case .loaded(let families):
            HSplitView {
                configurationControls(families)
                    .frame(minWidth: 310, idealWidth: 340, maxWidth: 410)
                configurationResults
                    .frame(minWidth: 440, maxWidth: .infinity)
            }
        }
    }

    private func configurationControls(_ families: [ErpProductFamily]) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.l) {
                VStack(alignment: .leading, spacing: Spacing.s) {
                    Text("Product Family")
                        .font(.headline)
                    Picker(
                        "Product Family",
                        selection: Binding(
                            get: { model.selectedFamilyId },
                            set: { next in Task { await model.selectFamily(next) } }
                        )
                    ) {
                        ForEach(families) { fam in
                            Text("\(fam.familyId) — \(fam.name)").tag(fam.familyId)
                        }
                    }
                    .labelsHidden()

                    if let family = model.selectedFamily {
                        Text(family.description)
                            .font(.callout)
                            .foregroundStyle(.secondary)

                        if !family.presets.isEmpty {
                            VStack(alignment: .leading, spacing: Spacing.xs) {
                                Text("Quick Presets")
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(.secondary)
                                ForEach(family.presets) { preset in
                                    Button {
                                        Task { await model.applyPreset(preset) }
                                    } label: {
                                        HStack {
                                            Image(systemName: preset.id.contains("clash") ? "exclamationmark.triangle.fill" : "checkmark.seal.fill")
                                                .foregroundStyle(preset.id.contains("clash") ? Palette.fail : Palette.pass)
                                            Text(preset.label)
                                                .lineLimit(1)
                                            Spacer()
                                        }
                                    }
                                    .buttonStyle(.bordered)
                                    .controlSize(.small)
                                }
                            }
                            .padding(.top, Spacing.xs)
                        }
                    }
                }

                Divider()

                if let family = model.selectedFamily {
                    VStack(alignment: .leading, spacing: Spacing.m) {
                        Text("Characteristics")
                            .font(.headline)

                        ForEach(family.characteristics) { def in
                            characteristicControl(def)
                        }
                    }
                }
            }
            .padding(Spacing.l)
        }
        .background(.background.secondary)
    }

    @ViewBuilder
    private func characteristicControl(_ def: ErpProductFamily.CharacteristicDef) -> some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            HStack {
                Text(def.label)
                    .font(.callout.weight(.medium))
                Spacer()
                if let unit = def.unit, !unit.isEmpty {
                    Text(unit)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            if let options = def.options, !options.isEmpty {
                let current = model.selections[def.name] ?? def.default ?? options[0]
                let picker = Picker(
                    def.label,
                    selection: Binding(
                        get: { current },
                        set: { val in Task { await model.updateSelection(def.name, value: val) } }
                    )
                ) {
                    ForEach(options, id: \.self) { opt in
                        Text(displayValue(opt, unit: def.unit)).tag(opt)
                    }
                }
                .labelsHidden()
                if options.count <= 4 {
                    picker.pickerStyle(.segmented)
                } else {
                    picker.pickerStyle(.menu)
                }
            } else if def.kind == "int_range", let minV = def.min?.number, let maxV = def.max?.number {
                let stepV = def.step?.number ?? 1
                let current = model.selections[def.name]?.number ?? def.default?.number ?? minV
                HStack(spacing: Spacing.s) {
                    Slider(
                        value: Binding(
                            get: { current },
                            set: { raw in
                                let snapped = (raw / stepV).rounded() * stepV
                                Task { await model.updateSelection(def.name, value: .number(snapped)) }
                            }
                        ),
                        in: minV...maxV,
                        step: stepV
                    )
                    Text("\(Int(current))\(def.unit.map { " \($0)" } ?? "")")
                        .font(.callout.monospacedDigit())
                        .frame(width: 62, alignment: .trailing)
                }
            }
        }
    }

    @ViewBuilder
    private var configurationResults: some View {
        switch model.configuration {
        case nil:
            Waiting("Running live constraint solver & 3D fit proof…")
        case .loading:
            Waiting("Building 3D geometry & running bomcad-fit…")
        case .failed(let error):
            FailureState("Configuration failed", error: error) {
                Task { await model.runConfigure() }
            }
        case .loaded(let res):
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.l) {
                    verdictBanner(res)
                    if !res.constraintViolations.isEmpty {
                        constraintViolationsCard(res.constraintViolations)
                    }
                    if !res.violations.isEmpty {
                        geometryViolationsCard(res.violations)
                    }
                    if res.status != .invalidConstraints {
                        pricingStrip(res)
                        fitChecksCard(res.fitResults)
                        explodedBomCard(res)
                        routingCard(res.routing)
                    }
                }
                .padding(Spacing.l)
            }
            .overlay(alignment: .topTrailing) {
                if model.isConfiguring {
                    ProgressView()
                        .controlSize(.small)
                        .padding(Spacing.m)
                }
            }
        }
    }

    private func verdictBanner(_ res: ErpConfigureResult) -> some View {
        let tint: Color = switch res.status {
        case .verified: Palette.pass
        case .blockedByGeometry: Palette.fail
        case .invalidConstraints: Palette.warning
        }
        let icon: String = switch res.status {
        case .verified: "checkmark.seal.fill"
        case .blockedByGeometry: "xmark.octagon.fill"
        case .invalidConstraints: "exclamationmark.triangle.fill"
        }

        return HStack(spacing: Spacing.m) {
            Image(systemName: icon)
                .font(.title)
                .foregroundStyle(tint)

            VStack(alignment: .leading, spacing: 3) {
                Text(res.status.title)
                    .font(.headline)
                    .foregroundStyle(tint)
                HStack(spacing: Spacing.m) {
                    if let minGap = res.minClearanceMm {
                        Text("Min Clearance: \(String(format: "%.2f", minGap)) mm")
                            .numberRole()
                    }
                    if res.maxInterferenceMm3 > 0 {
                        Text("Interference: \(String(format: "%.1f", res.maxInterferenceMm3)) mm³")
                            .numberRole()
                            .foregroundStyle(Palette.fail)
                    }
                    if !res.solidNames.isEmpty {
                        Text("\(res.solidNames.count) 3D solids")
                            .foregroundStyle(.secondary)
                    }
                }
                .font(.callout)
            }

            Spacer()

            if let stageView = ErpWorkbenchModel.stageViewSpec(for: res) {
                HStack(spacing: Spacing.s) {
                    Button {
                        tab.show(stageView)
                    } label: {
                        Label("Open in 3D Stage", systemImage: "cube.fill")
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.marine)

                    Button {
                        tab.openTab(stageView)
                    } label: {
                        Label("New Tab", systemImage: "plus.square.on.square")
                    }
                    .buttonStyle(.bordered)
                }
            }
        }
        .padding(Spacing.m)
        .background(tint.opacity(0.10), in: .rect(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .strokeBorder(tint.opacity(0.35), lineWidth: 1)
        )
    }

    private func constraintViolationsCard(_ list: [ErpConfigureResult.ConstraintViolation]) -> some View {
        ErpCard(title: "Declarative Constraint Violations", systemImage: "exclamationmark.triangle") {
            VStack(alignment: .leading, spacing: Spacing.s) {
                ForEach(list) { v in
                    HStack(alignment: .top, spacing: Spacing.s) {
                        BadgePill(v.ruleId, tint: Palette.warning)
                        Text(v.explanation)
                            .font(.callout)
                    }
                }
            }
        }
    }

    private func geometryViolationsCard(_ list: [ErpConfigureResult.GeometryViolation]) -> some View {
        ErpCard(title: "3D Geometry Clash Diagnostics (bomcad-fit)", systemImage: "exclamationmark.octagon") {
            VStack(alignment: .leading, spacing: Spacing.m) {
                ForEach(list) { v in
                    VStack(alignment: .leading, spacing: Spacing.xs) {
                        HStack {
                            Text(v.name).font(.callout.weight(.semibold))
                            Spacer()
                            BadgePill(
                                String(format: "Gap %.2f mm · %.1f mm³", v.gapMm, v.interferenceMm3),
                                tint: Palette.fail
                            )
                        }
                        Text(v.summary)
                            .font(.callout)
                            .foregroundStyle(.secondary)
                        Label(v.recommendation, systemImage: "lightbulb.fill")
                            .font(.callout)
                            .foregroundStyle(Palette.marine)
                    }
                    if v.id != list.last?.id { Divider() }
                }
            }
        }
    }

    private func pricingStrip(_ res: ErpConfigureResult) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 145), spacing: Spacing.m)], spacing: Spacing.s) {
            KpiCard(title: "Selling Price", value: "\(res.sellingPrice) \(res.currency)", subtitle: "Margin \(res.marginPct)%", tint: Palette.marine)
            KpiCard(title: "Unit Cost", value: "\(res.unitCost) \(res.currency)", subtitle: "Mat \(res.materialCost) + Conv \(res.conversionCost)", tint: .secondary)
            KpiCard(title: "Gross Margin", value: "\(res.grossMargin) \(res.currency)", subtitle: "\(res.bom.count) BOM lines", tint: Palette.pass)
            KpiCard(title: "Total Lead Time", value: "\(res.leadDays) days", subtitle: "Shop \(res.shopLeadDays)d · Proc \(res.procurementLeadDays)d", tint: .secondary)
        }
    }

    private func fitChecksCard(_ checks: [ErpConfigureResult.FitCheckResult]) -> some View {
        ErpCard(title: "Live 3D Fit & Clearance Proof (\(checks.count) pairs)", systemImage: "ruler") {
            VStack(spacing: 0) {
                HStack {
                    Text("Check").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Solids").frame(width: 180, alignment: .leading)
                    Text("Measured").frame(width: 90, alignment: .trailing)
                    Text("Target").frame(width: 82, alignment: .trailing)
                    Text("Status").frame(width: 82, alignment: .trailing)
                }
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
                .padding(.vertical, Spacing.xs)
                Divider()

                ForEach(checks) { c in
                    HStack {
                        Text(c.name)
                            .lineLimit(1)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Text("\(c.sideA.joined(separator: ",")) ↔ \(c.sideB.joined(separator: ","))")
                            .idRole(beside: .callout)
                            .lineLimit(1)
                            .frame(width: 180, alignment: .leading)
                        Text(String(format: "%.2f mm", c.gapMm))
                            .numberRole()
                            .foregroundStyle(c.passed ? Color.primary : Palette.fail)
                            .frame(width: 90, alignment: .trailing)
                        Text(String(format: "≥ %.1f mm", c.targetMinGapMm))
                            .numberRole()
                            .foregroundStyle(.secondary)
                            .frame(width: 82, alignment: .trailing)
                        HStack(spacing: 4) {
                            Image(systemName: c.passed ? "checkmark.circle.fill" : "xmark.circle.fill")
                                .foregroundStyle(c.passed ? Palette.pass : Palette.fail)
                            Text(c.passed ? "Pass" : "Fail")
                        }
                        .frame(width: 82, alignment: .trailing)
                    }
                    .font(.callout)
                    .padding(.vertical, Spacing.xs + 1)
                    Divider()
                }
            }
        }
    }

    private func explodedBomCard(_ res: ErpConfigureResult) -> some View {
        ErpCard(title: "Exploded Variant BOM (\(res.bom.count) lines)", systemImage: "list.bullet.indent") {
            VStack(spacing: 0) {
                HStack {
                    Text("#").frame(width: 34, alignment: .leading)
                    Text("Part ID").frame(width: 145, alignment: .leading)
                    Text("Description").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Qty").frame(width: 72, alignment: .trailing)
                    Text("Extended").frame(width: 100, alignment: .trailing)
                    Text("Lead").frame(width: 56, alignment: .trailing)
                }
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
                .padding(.vertical, Spacing.xs)
                Divider()

                ForEach(res.bom) { line in
                    HStack {
                        Text("\(line.itemNo)").numberRole().foregroundStyle(.secondary).frame(width: 34, alignment: .leading)
                        Text(line.partId).idRole(beside: .callout).lineLimit(1).frame(width: 145, alignment: .leading)
                        Text(line.description).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                        Text("\(line.qty) \(line.unit)").numberRole().frame(width: 72, alignment: .trailing)
                        Text("\(line.extendedCost) \(line.currency)").numberRole().frame(width: 100, alignment: .trailing)
                        Text("\(line.leadTimeDays)d").numberRole().foregroundStyle(.secondary).frame(width: 56, alignment: .trailing)
                    }
                    .font(.callout)
                    .padding(.vertical, Spacing.xs)
                    Divider()
                }
            }
        }
    }

    private func routingCard(_ ops: [ErpConfigureResult.RoutingOp]) -> some View {
        ErpCard(title: "Variant Shop Routing (\(ops.count) operations)", systemImage: "gearshape.2") {
            VStack(spacing: 0) {
                HStack {
                    Text("Seq").frame(width: 44, alignment: .leading)
                    Text("Work Center").frame(width: 118, alignment: .leading)
                    Text("Operation").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Setup").frame(width: 74, alignment: .trailing)
                    Text("Run").frame(width: 74, alignment: .trailing)
                }
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
                .padding(.vertical, Spacing.xs)
                Divider()
                ForEach(ops) { op in
                    HStack {
                        Text("\(op.seq)").numberRole().frame(width: 44, alignment: .leading)
                        Text(op.workCenterId).idRole(beside: .callout).frame(width: 118, alignment: .leading)
                        Text(op.description).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                        Text("\(op.setupMinutes) m").numberRole().foregroundStyle(.secondary).frame(width: 74, alignment: .trailing)
                        Text("\(op.runMinutes) m").numberRole().frame(width: 74, alignment: .trailing)
                    }
                    .font(.callout)
                    .padding(.vertical, Spacing.xs)
                    Divider()
                }
            }
        }
    }

    private func displayValue(_ val: JSONValue, unit: String?) -> String {
        let base: String = switch val {
        case .string(let s): s
        case .number(let n): n.rounded() == n ? "\(Int(n))" : "\(n)"
        case .bool(let b): b ? "Yes" : "No"
        default: ""
        }
        guard let unit, !unit.isEmpty, val.number != nil else { return base }
        return "\(base) \(unit)"
    }
}

// MARK: - 3. Ledger & MRP (MD04)

private struct LedgerMrpSectionView: View {
    let model: ErpWorkbenchModel

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.l) {
                ledgerSection
                mrpSection
            }
            .padding(Spacing.l)
        }
    }

    @ViewBuilder
    private var ledgerSection: some View {
        switch model.ledger {
        case .loading:
            ErpCard(title: "Stock Ledger & GL Reconciliation", systemImage: "tray.2") {
                ProgressView("Projecting stock ledger…")
            }
        case .failed(let error):
            FailureState("Couldn't project stock ledger", error: error) {
                Task { await model.loadLedger(refresh: true) }
            }
        case .loaded(let report):
            ErpCard(title: "Live MATDOC Stock Ledger & 0.00 GL Reconciliation", systemImage: "tray.2") {
                if report.companies.isEmpty {
                    Text("No stock movements posted in this workspace.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    VStack(alignment: .leading, spacing: Spacing.m) {
                        HStack {
                            Picker(
                                "Company",
                                selection: Binding(
                                    get: { model.selectedCompany ?? report.companies[0].company },
                                    set: { model.selectedCompany = $0 }
                                )
                            ) {
                                ForEach(report.companies) { co in
                                    Text("\(co.company) · \(co.legalName) (\(co.currency))").tag(co.company)
                                }
                            }
                            .frame(maxWidth: 380)

                            Spacer()

                            BadgePill(
                                report.allReconciled ? "All Entities GL Variance 0.00" : "GL Variance Alert",
                                tint: report.allReconciled ? Palette.pass : Palette.fail
                            )
                        }

                        if let co = model.activeCompanyLedger {
                            let rec = co.reconciliation
                            LazyVGrid(columns: [GridItem(.adaptive(minimum: 130), spacing: Spacing.s)], spacing: Spacing.s) {
                                MetricReadout(label: "Subledger Total", value: "\(rec.subledgerTotalValue) \(co.currency)")
                                MetricReadout(label: "GL 1300 Raw", value: rec.glRaw1300)
                                MetricReadout(label: "GL 1310 WIP", value: rec.glWip1310)
                                MetricReadout(label: "GL 1320 FG", value: rec.glFg1320)
                                MetricReadout(label: "GL 1330 Q-Stock", value: rec.glQStock1330)
                                MetricReadout(label: "GL 1340 Quar.", value: rec.glQuarantine1340)
                                MetricReadout(label: "GL 1390 Transit", value: rec.glInTransit1390)
                                MetricReadout(
                                    label: "GL Variance",
                                    value: rec.difference,
                                    tint: rec.isReconciled ? Palette.pass : Palette.fail
                                )
                            }

                            Divider()

                            HStack(spacing: Spacing.l) {
                                MetricReadout(label: "Unrestricted", value: co.bucketTotals.unrestrictedQty)
                                MetricReadout(label: "Reserved", value: co.bucketTotals.reservedQty)
                                MetricReadout(label: "Available", value: co.bucketTotals.availableQty)
                                MetricReadout(label: "Q-Stock (ETO)", value: co.bucketTotals.qStockQty)
                                MetricReadout(label: "Quarantine", value: co.bucketTotals.quarantineQty)
                                MetricReadout(label: "In-Transit", value: co.bucketTotals.inTransitQty)
                            }

                            if !co.positions.isEmpty {
                                Divider()
                                VStack(spacing: 0) {
                                    HStack {
                                        Text("Part").frame(maxWidth: .infinity, alignment: .leading)
                                        Text("Plant / Loc").frame(width: 120, alignment: .leading)
                                        Text("Bucket").frame(width: 145, alignment: .leading)
                                        Text("On-Hand").frame(width: 78, alignment: .trailing)
                                        Text("Avail").frame(width: 78, alignment: .trailing)
                                        Text("Valuation").frame(width: 112, alignment: .trailing)
                                    }
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(.secondary)
                                    .padding(.vertical, Spacing.xs)
                                    Divider()

                                    ForEach(co.positions.prefix(40)) { pos in
                                        HStack {
                                            Text(pos.partId).idRole(beside: .callout).frame(maxWidth: .infinity, alignment: .leading)
                                            Text("\(pos.plant)/\(pos.storageLocation)").font(.callout).foregroundStyle(.secondary).frame(width: 120, alignment: .leading)
                                            Text(pos.bucket).font(.callout).lineLimit(1).frame(width: 145, alignment: .leading)
                                            Text("\(pos.onHand) \(pos.unit)").numberRole().frame(width: 78, alignment: .trailing)
                                            Text(pos.available).numberRole().frame(width: 78, alignment: .trailing)
                                            Text("\(pos.totalValue) \(pos.currency)").numberRole().frame(width: 112, alignment: .trailing)
                                        }
                                        .font(.callout)
                                        .padding(.vertical, Spacing.xs)
                                        Divider()
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private var mrpSection: some View {
        switch model.mrp {
        case .loading:
            ErpCard(title: "Time-Phased MRP (MD04) & Finite-Capacity APS", systemImage: "calendar.badge.clock") {
                ProgressView("Running live MRP & APS…")
            }
        case .failed(let error):
            FailureState("Couldn't run MRP", error: error) {
                Task { await model.loadMrp() }
            }
        case .loaded(let report):
            ErpCard(title: "Time-Phased MRP (MD04) & Finite-Capacity APS", systemImage: "calendar.badge.clock") {
                if !report.hasMrpData {
                    Text("No MRP demand/supply snapshot (`mrp_input`) present in this workspace.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    VStack(alignment: .leading, spacing: Spacing.m) {
                        HStack(spacing: Spacing.l) {
                            MetricReadout(label: "Planning Date", value: report.planningDate)
                            MetricReadout(label: "Planned Orders", value: "\(report.plannedOrders.count)")
                            MetricReadout(label: "Planned Spend", value: report.totalPlannedSpend)
                            MetricReadout(
                                label: "Exceptions",
                                value: "\(report.exceptions.count)",
                                tint: report.exceptions.isEmpty ? Palette.pass : Palette.warning
                            )
                        }

                        if !report.workCenterLoads.isEmpty {
                            Divider()
                            Text("APS Finite-Capacity Work Center Load")
                                .font(.subheadline.weight(.semibold))
                            ForEach(report.workCenterLoads) { wc in
                                VStack(alignment: .leading, spacing: 4) {
                                    HStack {
                                        Text("\(wc.workCenterId) — \(wc.name)")
                                            .font(.callout.weight(.medium))
                                        Spacer()
                                        Text("Peak \(wc.peakFiniteLoadPct)% · Avg \(wc.avgFiniteUtilizationPct)%")
                                            .font(.callout)
                                            .numberRole()
                                            .foregroundStyle(wc.overloadedDays > 0 ? Palette.fail : .secondary)
                                        if wc.overloadedDays > 0 {
                                            BadgePill("\(wc.overloadedDays)d overloaded", tint: Palette.fail)
                                        }
                                    }
                                    ProgressView(value: min(wc.peakLoadFraction, 1.0))
                                        .tint(wc.overloadedDays > 0 ? Palette.fail : Palette.marine)
                                }
                            }
                        }

                        if !report.exceptions.isEmpty {
                            Divider()
                            Text("Planner Exceptions (\(report.exceptions.count))")
                                .font(.subheadline.weight(.semibold))
                            ForEach(report.exceptions.prefix(20)) { ex in
                                HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                                    BadgePill(ex.kind.uppercased(), tint: ex.kind == "shortage" || ex.kind == "past_due" ? Palette.fail : Palette.warning)
                                    Text(ex.partId).idRole(beside: .callout)
                                    Text(ex.message).font(.callout)
                                    Spacer()
                                    Text(ex.date).font(.caption).numberRole().foregroundStyle(.secondary)
                                }
                            }
                        }

                        if !report.md04Lists.isEmpty {
                            Divider()
                            HStack {
                                Text("MD04 Stock / Requirements List")
                                    .font(.subheadline.weight(.semibold))
                                Spacer()
                                Picker(
                                    "SKU",
                                    selection: Binding(
                                        get: { model.selectedMd04Part ?? report.md04Lists[0].id },
                                        set: { model.selectedMd04Part = $0 }
                                    )
                                ) {
                                    ForEach(report.md04Lists) { list in
                                        Text("\(list.partId) (\(list.plant) · LLC \(list.llc))").tag(list.id)
                                    }
                                }
                                .frame(maxWidth: 320)
                            }

                            if let md04 = model.activeMd04List {
                                VStack(spacing: 0) {
                                    HStack {
                                        Text("Date").frame(width: 96, alignment: .leading)
                                        Text("Element").frame(width: 120, alignment: .leading)
                                        Text("Reference").frame(maxWidth: .infinity, alignment: .leading)
                                        Text("Change").frame(width: 82, alignment: .trailing)
                                        Text("Available").frame(width: 86, alignment: .trailing)
                                    }
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(.secondary)
                                    .padding(.vertical, Spacing.xs)
                                    Divider()

                                    ForEach(md04.rows) { row in
                                        HStack {
                                            Text(row.date).numberRole().frame(width: 96, alignment: .leading)
                                            Text(row.kindDisplayName).frame(width: 120, alignment: .leading)
                                            Text(row.referenceId).idRole(beside: .callout).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                                            Text(row.changeQty)
                                                .numberRole()
                                                .foregroundStyle(row.changeQty.hasPrefix("-") ? Palette.fail : Palette.pass)
                                                .frame(width: 82, alignment: .trailing)
                                            Text(row.availableQty)
                                                .numberRole()
                                                .fontWeight(.medium)
                                                .frame(width: 86, alignment: .trailing)
                                        }
                                        .font(.callout)
                                        .padding(.vertical, Spacing.xs)
                                        Divider()
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

// MARK: - 4. SAP Shadow Audit & Statutory Compliance

private struct AuditComplianceSectionView: View {
    let model: ErpWorkbenchModel

    var body: some View {
        switch model.audit {
        case .loading:
            Waiting("Running SAP shadow-diff audit & xmllint schema validation…")
        case .failed(let error):
            FailureState("Couldn't run ERP audit", error: error) {
                Task { await model.loadAudit() }
            }
        case .loaded(let report):
            ScrollView {
                VStack(alignment: .leading, spacing: Spacing.l) {
                    sapCard(report.sap)
                    complianceCard(report.compliance)
                }
                .padding(Spacing.l)
            }
        }
    }

    private func sapCard(_ sap: ErpAuditReport.SapAudit) -> some View {
        @Bindable var model = model
        return ErpCard(title: "SAP S/4HANA + Business One (B1) Shadow-Diff Audit", systemImage: "exclamationmark.shield") {
            VStack(alignment: .leading, spacing: Spacing.m) {
                HStack(spacing: Spacing.l) {
                    MetricReadout(label: "Total Anomalies", value: "\(sap.summary.totalAnomalies)")
                    MetricReadout(label: "Critical", value: "\(sap.summary.criticalCount)", tint: sap.summary.criticalCount > 0 ? Palette.fail : .secondary)
                    MetricReadout(label: "Errors", value: "\(sap.summary.errorCount)", tint: sap.summary.errorCount > 0 ? Palette.warning : .secondary)
                    MetricReadout(label: "Warnings", value: "\(sap.summary.warningCount)")
                    MetricReadout(label: "Rescue Plans", value: "\(sap.summary.rescuePlanCount)", tint: Palette.marine)
                    Spacer()
                    Picker("Severity", selection: $model.auditSeverityFilter) {
                        Text("All").tag("all")
                        Text("Critical").tag("critical")
                        Text("Error").tag("error")
                        Text("Warning").tag("warning")
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .frame(width: 240)
                }

                if model.filteredSapAnomalies.isEmpty {
                    Text(sap.source == "none"
                        ? "No SAP S/4 or B1 CSV extracts found in this workspace."
                        : "No anomalies match the selected severity filter.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    Divider()
                    ForEach(model.filteredSapAnomalies) { anomaly in
                        VStack(alignment: .leading, spacing: Spacing.xs) {
                            HStack(spacing: Spacing.s) {
                                BadgePill(
                                    anomaly.severity.uppercased(),
                                    tint: anomaly.severity == "critical" ? Palette.fail : (anomaly.severity == "error" ? Palette.warning : .secondary)
                                )
                                BadgePill(anomaly.categoryLabel, tint: Palette.marine)
                                Text(anomaly.code).idRole(beside: .callout)
                                Text(anomaly.recordId).idRole(beside: .callout)
                                Spacer()
                                Text(anomaly.entities.joined(separator: " · "))
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            Text(anomaly.description)
                                .font(.callout)
                            Text("Remediation: \(anomaly.remediation)")
                                .font(.callout)
                                .foregroundStyle(.secondary)

                            if let plan = anomaly.rescuePlan {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text("Rescue STO Plan · \(plan.b1DocNum) · Rescued \(plan.rescuedQty)/\(plan.shortfallQty) \(plan.unit)")
                                        .font(.caption.weight(.semibold))
                                        .foregroundStyle(Palette.marine)
                                    ForEach(plan.legs) { leg in
                                        Text("  Transfer \(leg.transferQty) \(leg.unit) of \(leg.canonicalPartId): \(leg.fromCompany)/\(leg.fromPlant) (\(leg.fromStorageLocation)) → \(leg.toCompany)/\(leg.toPlant) (\(leg.toWarehouse)) · \(leg.estimatedLeadDays)d")
                                            .font(.caption)
                                            .numberRole()
                                    }
                                }
                                .padding(Spacing.s)
                                .background(Palette.marine.opacity(0.08), in: .rect(cornerRadius: 6))
                            }
                        }
                        if anomaly.id != model.filteredSapAnomalies.last?.id { Divider() }
                    }
                }
            }
        }
    }

    private func complianceCard(_ comp: ErpAuditReport.ComplianceAudit) -> some View {
        ErpCard(title: "Statutory Tax & E-Invoice Compliance (US / DE / MX)", systemImage: "doc.badge.checkmark") {
            VStack(alignment: .leading, spacing: Spacing.m) {
                HStack(spacing: Spacing.l) {
                    MetricReadout(label: "Artifacts Verified", value: "\(comp.totalCount)")
                    MetricReadout(label: "Passed", value: "\(comp.passedCount)", tint: Palette.pass)
                    MetricReadout(label: "Failed", value: "\(comp.failedCount)", tint: comp.failedCount > 0 ? Palette.fail : .secondary)
                }

                if comp.artifacts.isEmpty {
                    Text("No statutory compliance artifacts found under `compliance/` in this workspace.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    Divider()
                    ForEach(comp.artifacts) { art in
                        HStack(alignment: .top, spacing: Spacing.m) {
                            Image(systemName: art.valid ? "checkmark.seal.fill" : "xmark.seal.fill")
                                .font(.title3)
                                .foregroundStyle(art.valid ? Palette.pass : Palette.fail)

                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: Spacing.s) {
                                    BadgePill(art.jurisdiction, tint: Palette.marine)
                                    Text(art.format).font(.callout.weight(.semibold))
                                    Text(art.invoiceId).idRole(beside: .callout)
                                    Text("(\(art.company))").font(.caption).foregroundStyle(.secondary)
                                }
                                Text(art.validator)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.secondary)
                                if let uuid = art.fiscalUuid {
                                    Text("SAT UUID: \(uuid)")
                                        .font(.caption.monospaced())
                                        .foregroundStyle(Palette.marine)
                                        .textSelection(.enabled)
                                }
                                Text(art.summary)
                                    .font(.callout)
                                    .foregroundStyle(.secondary)
                                ForEach(art.errors, id: \.self) { err in
                                    Text(err)
                                        .font(.caption)
                                        .foregroundStyle(Palette.fail)
                                }
                            }

                            Spacer()

                            if let path = art.path {
                                Button("Reveal") {
                                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                        }
                        if art.id != comp.artifacts.last?.id { Divider() }
                    }
                }
            }
        }
    }
}

// MARK: - Reusable Native macOS Components

private struct ErpCard<Content: View>: View {
    let title: String
    let systemImage: String
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            Label(title, systemImage: systemImage)
                .font(.headline)
            content
        }
        .padding(Spacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.background.secondary, in: .rect(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .strokeBorder(Color.primary.opacity(0.08), lineWidth: 1)
        )
    }
}

private struct KpiCard: View {
    let title: String
    let value: String
    let subtitle: String
    let tint: Color

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title)
                .font(.caption.weight(.medium))
                .foregroundStyle(.secondary)
            Text(value)
                .font(.title3.weight(.semibold))
                .numberRole()
                .foregroundStyle(tint)
                .lineLimit(1)
            Text(subtitle)
                .font(.caption)
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
        .padding(Spacing.m)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.background.secondary, in: .rect(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .strokeBorder(Color.primary.opacity(0.08), lineWidth: 1)
        )
    }
}

private struct MetricReadout: View {
    let label: String
    let value: String
    var tint: Color = .primary

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(.caption)
                .foregroundStyle(.secondary)
            Text(value)
                .font(.callout.weight(.semibold))
                .numberRole()
                .foregroundStyle(tint)
                .textSelection(.enabled)
        }
    }
}

private struct BadgePill: View {
    let text: String
    let tint: Color

    init(_ text: String, tint: Color) {
        self.text = text
        self.tint = tint
    }

    var body: some View {
        Text(text)
            .font(.caption.weight(.medium))
            .foregroundStyle(tint)
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(tint.opacity(0.14), in: .capsule)
    }
}

private struct BrowserLaunchSheet: View {
    let url: URL
    let command: String
    let dismiss: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            Label("Open Browser ERP Workbench", systemImage: "globe")
                .font(.title3.weight(.semibold))
            Text("Start the local BOMCAD server in Terminal to open this workspace in your browser, or open the URL directly if it is already running.")
                .font(.callout)
                .foregroundStyle(.secondary)
            Text(command)
                .font(.callout.monospaced())
                .textSelection(.enabled)
                .padding(Spacing.s)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(.quinary, in: .rect(cornerRadius: 6))
            HStack {
                CopyButton("Copy Command", text: command)
                Spacer()
                Button("Open \(url.absoluteString)") {
                    NSWorkspace.shared.open(url)
                    dismiss()
                }
                .buttonStyle(.borderedProminent)
                .tint(Palette.marine)
                Button("Close", action: dismiss)
            }
        }
        .padding(Spacing.xl)
        .frame(width: 520)
    }
}
