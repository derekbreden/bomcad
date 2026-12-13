import AppKit
import Design
import Engine
import Observation
import SwiftUI

/// The five live Horizon 4 Enterprise ERP workspaces inside the native Mac workbench.
public enum ErpSection: String, CaseIterable, Identifiable, Sendable {
    case overview
    case configurator
    case ledgerMrp
    case auditCompliance
    case copilotsDocs

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .overview: "Overview & Entities"
        case .configurator: "3D Variant CPQ"
        case .ledgerMrp: "Ledger & MRP (MD04)"
        case .auditCompliance: "7-Country Audit & Tax"
        case .copilotsDocs: "Copilots & Printable Docs"
        }
    }

    public var shortTitle: String {
        switch self {
        case .overview: "Overview"
        case .configurator: "3D CPQ"
        case .ledgerMrp: "Ledger & MRP"
        case .auditCompliance: "Audit & Tax"
        case .copilotsDocs: "Copilots & Docs"
        }
    }

    public var systemImage: String {
        switch self {
        case .overview: "building.2"
        case .configurator: "cube.transparent"
        case .ledgerMrp: "chart.bar.doc.horizontal"
        case .auditCompliance: "checkmark.shield"
        case .copilotsDocs: "sparkles"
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
    public private(set) var copilots: Loadable<ErpCopilotsReport> = .loading

    // 3D Variant CPQ state
    public private(set) var families: Loadable<[ErpProductFamily]> = .loading
    public var selectedFamilyId: String = "VT-MCR"
    public var selections: [String: JSONValue] = [:]
    public private(set) var configuration: Loadable<ErpConfigureResult>? = nil
    public private(set) var isConfiguring = false

    // Sub-selections for Ledger, MRP, Audit, and Copilots filters
    public var selectedCompany: String?
    public var selectedMd04Part: String?
    public var auditSeverityFilter: String = "all"
    public var complianceCountryFilter: String = "ALL"
    public var copilotStatusFilter: String = "all"
    public var expandedProposalIds: Set<String> = []

    // Printable PDF / Hybrid PDF/A-3b export feedback
    public private(set) var exportingPdfKind: String? = nil
    public private(set) var lastExportedPdf: ErpPdfExportResult? = nil
    public private(set) var pdfExportError: String? = nil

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

    public var filteredComplianceArtifacts: [ErpAuditReport.ComplianceAudit.Artifact] {
        guard let list = audit.value?.compliance.artifacts else { return [] }
        let active = complianceCountryFilter.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        if active.isEmpty || active == "ALL" { return list }
        return list.filter { String($0.jurisdiction.prefix(2)).uppercased() == active }
    }

    public func selectComplianceCountry(_ code: String) {
        let normalized = code.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        if normalized.isEmpty || normalized == "ALL" {
            complianceCountryFilter = "ALL"
        } else if complianceCountryFilter.uppercased() == normalized {
            complianceCountryFilter = "ALL"
        } else {
            complianceCountryFilter = normalized
        }
    }

    public var filteredCopilotProposals: [ErpCopilotsReport.Proposal] {
        guard let list = copilots.value?.proposals else { return [] }
        if copilotStatusFilter == "all" { return list }
        return list.filter { $0.status.caseInsensitiveCompare(copilotStatusFilter) == .orderedSame }
    }

    public func toggleProposalEvidence(_ id: String) {
        if expandedProposalIds.contains(id) {
            expandedProposalIds.remove(id)
        } else {
            expandedProposalIds.insert(id)
        }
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
        case .copilotsDocs:
            await loadCopilots(refresh: refresh)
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

    public func loadCopilots(refresh: Bool = false, dryRunPreview: Bool? = nil) async {
        if refresh || copilots.value == nil { copilots = .loading }
        do {
            var args: [String: JSONValue] = ["workspace": .string(workspacePath)]
            if let dryRunPreview { args["dry_run_preview"] = .bool(dryRunPreview) }
            let reply: ErpCopilotsReport = try await requests.call("erp.copilots", args)
            copilots = .loaded(reply)
        } catch is CancellationError {
        } catch {
            copilots = .failed(EngineError(error))
        }
    }

    @discardableResult
    public func exportPdf(
        kind: String,
        outPath: String? = nil,
        openInPreview: Bool = false,
        revealInFinder: Bool = false
    ) async -> ErpPdfExportResult? {
        exportingPdfKind = kind
        pdfExportError = nil
        defer { exportingPdfKind = nil }
        do {
            var args: [String: JSONValue] = [
                "workspace": .string(workspacePath),
                "kind": .string(kind),
            ]
            if let outPath { args["out_path"] = .string(outPath) }
            let reply: ErpPdfExportResult = try await requests.call("erp.export_pdf", args)
            lastExportedPdf = reply
            let fileURL = URL(fileURLWithPath: reply.path)
            if openInPreview {
                NSWorkspace.shared.open(fileURL)
            }
            if revealInFinder {
                NSWorkspace.shared.activateFileViewerSelecting([fileURL])
            }
            return reply
        } catch is CancellationError {
            return nil
        } catch {
            pdfExportError = EngineError(error).localizedDescription
            return nil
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

    public init(tab: TabModel, model: ErpWorkbenchModel? = nil) {
        self.tab = tab
        _model = State(
            initialValue: model ?? ErpWorkbenchModel(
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
        .task(id: "\(tab.id.uuidString)-\(model.section.rawValue)") {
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
            .frame(maxWidth: 620)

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
        case .copilotsDocs:
            CopilotsDocsSectionView(model: model)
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
                VStack(alignment: .leading, spacing: Spacing.m) {
                    kpiStrip(ov)
                    if let p2 = ov.phase2 {
                        phase2OperationsCard(p2)
                    }
                    entitiesCard(ov)
                    if let cons = ov.consolidation {
                        consolidationCard(cons)
                    }
                    if let hsm = ov.homesodamachine {
                        homesodamachineCard(hsm)
                    }
                    if !ov.plants.isEmpty || ov.ecm.totalEcos > 0 {
                        plantsAndEcmCard(ov)
                    }
                }
                .padding(Spacing.l)
                .padding(.bottom, 24)
            }
        }
    }

    private func overviewGrid<Content: View>(
        items: Int, minWidth: CGFloat, @ViewBuilder content: () -> Content
    ) -> some View {
        let gap = Spacing.m
        let cells = content()
        func grid(_ columns: Int) -> some View {
            LazyVGrid(
                columns: Array(repeating: GridItem(.flexible(), spacing: gap, alignment: .topLeading), count: columns),
                spacing: gap
            ) { cells }
            .frame(minWidth: CGFloat(columns) * minWidth + CGFloat(columns - 1) * gap)
        }
        return ViewThatFits(in: .horizontal) {
            grid(items)
            if items == 6 { grid(3) }
            grid(2)
            grid(1)
        }
    }

    private func kpiStrip(_ ov: ErpOverview) -> some View {
        overviewGrid(items: 6, minWidth: 185) {
            KpiCard(
                title: "Legal entities",
                value: "\(ov.companies.count)",
                subtitle: "\(ov.plants.count) plants · FY\(ov.fiscalYear)",
                tint: Palette.marine
            )
            KpiCard(
                title: "Events",
                value: ov.eventCount.formatted(),
                subtitle: ov.allLedgersReconciled ? "All GL variances 0.00" : "Variance detected",
                tint: ov.allLedgersReconciled ? Palette.pass : Palette.fail
            )
            KpiCard(
                title: "Consolidation",
                value: ov.consolidation.map { $0.isBalanced ? "Balanced" : "Unbalanced" } ?? "Single / Unposted",
                subtitle: ov.consolidation.map {
                    "\($0.balanceDifference) \($0.reportingCurrency) gap · \($0.eliminationsCount) eliminations"
                } ?? "Post multi-entity journals",
                tint: ov.consolidation?.isBalanced == true ? Palette.pass : .secondary
            )
            KpiCard(
                title: "MRP exceptions",
                value: ov.mrp.map { "\($0.exceptionsCount)" } ?? "—",
                subtitle: ov.mrp.map {
                    "\($0.plannedOrdersCount) planned · \($0.overloadedWorkCenters) overloads"
                } ?? "No MRP snapshot",
                tint: (ov.mrp?.exceptionsCount ?? 0) > 0 ? Palette.warning : Palette.pass
            )
            KpiCard(
                title: "SAP discrepancies",
                value: ov.sap.map { "\($0.totalAnomalies)" } ?? "0",
                subtitle: ov.sap.map {
                    "\($0.criticalCount) critical · \($0.rescuePlanCount) \($0.rescuePlanCount == 1 ? "rescue plan" : "rescue plans")"
                } ?? "No SAP extracts",
                tint: (ov.sap?.criticalCount ?? 0) > 0 ? Palette.fail : ((ov.sap?.totalAnomalies ?? 0) > 0 ? Palette.warning : Palette.pass)
            )
            KpiCard(
                title: "Statutory checks",
                value: ov.compliance.total > 0 ? "\(ov.compliance.passed)/\(ov.compliance.total) valid" : "0 Artifacts",
                subtitle: complianceSubtitle(ov.compliance),
                tint: ov.compliance.failed == 0 ? Palette.pass : Palette.fail
            )
        }
    }

    private func complianceSubtitle(_ comp: ErpOverview.ComplianceOverviewSummary) -> String {
        if comp.failed > 0 {
            return "\(comp.failed) failed validation"
        }
        let codes = comp.byJurisdiction.keys.sorted()
        if codes.isEmpty {
            return "US·DE·MX·FR·IT·BR·IN ready"
        }
        return "\(codes.joined(separator: "·")) verified"
    }

    private struct OperationHeading<Content: View>: View {
        @ViewBuilder let content: Content

        var body: some View {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 6) { content }
                    .fixedSize(horizontal: true, vertical: false)
                VStack(alignment: .leading, spacing: 4) { content }
            }
        }
    }

    private func phase2OperationsCard(_ p2: ErpOverview.Phase2OperationsSummary) -> some View {
        ErpCard(title: "Plant operations", systemImage: "gearshape.2.fill") {
            VStack(alignment: .leading, spacing: Spacing.m) {
                overviewGrid(items: 4, minWidth: 220) {
                    VStack(alignment: .leading, spacing: 4) {
                        OperationHeading {
                            Label("Warehouse", systemImage: "shippingbox.fill")
                                .font(.callout.weight(.semibold))
                            BadgePill(
                                p2.wms.conservationVerified ? "Balanced" : "Idle",
                                tint: p2.wms.conservationVerified ? Palette.pass : .secondary
                            )
                        }
                        Text("\(p2.wms.occupiedBins) of \(p2.wms.binsCount) bins occupied · \(p2.wms.wavesCount) waves · \(p2.wms.handlingUnitsCount) handling units")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Text("\(p2.wms.eventCount) warehouse events")
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        OperationHeading {
                            Label("Shop floor", systemImage: "cube.transparent.fill")
                                .font(.callout.weight(.semibold))
                            BadgePill(
                                p2.mes.stationsCount > 0 ? "\(p2.mes.stationsCount) stations" : "Standby",
                                tint: p2.mes.stationsCount > 0 ? Palette.marine : .secondary
                            )
                        }
                        Text("\(p2.mes.dispatchItemsCount) queued · \(p2.mes.executionsCount) \(p2.mes.executionsCount == 1 ? "run" : "runs") · \(p2.mes.genealogyLinksCount) trace links · \(p2.mes.frozenAsBuiltCount) as-built")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Text("\(p2.mes.eventCount) production events")
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        OperationHeading {
                            Label("Maintenance", systemImage: "wrench.and.screwdriver.fill")
                                .font(.callout.weight(.semibold))
                            BadgePill(
                                p2.maintenance.activeBreakdownsCount > 0
                                    ? "\(p2.maintenance.activeBreakdownsCount) Breakdown"
                                    : (p2.maintenance.duePmOrdersCount > 0 ? "\(p2.maintenance.duePmOrdersCount) PM Due" : "Healthy"),
                                tint: p2.maintenance.activeBreakdownsCount > 0
                                    ? Palette.fail
                                    : (p2.maintenance.duePmOrdersCount > 0 ? Palette.warning : Palette.pass)
                            )
                        }
                        Text("\(p2.maintenance.equipmentCount) assets · \(p2.maintenance.pmPlansCount) PM plans · \(p2.maintenance.ordersCount) orders")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Text("\(p2.maintenance.eventCount) maintenance events")
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        OperationHeading {
                            Label("Copilots", systemImage: "sparkles")
                                .font(.callout.weight(.semibold))
                            BadgePill(
                                "\(p2.docs.templatesAvailable) PDF templates",
                                tint: Palette.marine
                            )
                        }
                        Text("\(p2.copilots.pendingApproval) pending · \(p2.copilots.approved) approved · \(p2.copilots.executed) executed · \(p2.wire.filesCount) EDI/IDoc")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Button {
                            model.section = .copilotsDocs
                        } label: {
                            Label("Review requests and PDFs", systemImage: "arrow.right.circle")
                        }
                        .buttonStyle(.link)
                        .font(.caption.weight(.medium))
                    }
                }
            }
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
                        Text("Origin").frame(width: 130, alignment: .leading)
                        Text("Stock Subledger").frame(width: 145, alignment: .trailing)
                        Text("GL 1300–1390").frame(width: 145, alignment: .trailing)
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
                                .frame(width: 130, alignment: .leading)

                            Text("\(formatDecimalString(co.stockValue)) \(co.functionalCurrency)")
                                .numberRole()
                                .frame(width: 145, alignment: .trailing)

                            Text("\(formatDecimalString(co.glInventoryValue)) \(co.functionalCurrency)")
                                .numberRole()
                                .frame(width: 145, alignment: .trailing)

                            HStack(spacing: 4) {
                                Image(systemName: co.isReconciled ? "checkmark.circle.fill" : "xmark.circle.fill")
                                    .foregroundStyle(co.isReconciled ? Palette.pass : Palette.fail)
                                Text(formatDecimalString(co.glVariance)).numberRole()
                            }
                            .frame(width: 96, alignment: .trailing)

                            Text(co.eventCount.formatted())
                                .numberRole()
                                .foregroundStyle(.secondary)
                                .frame(width: 64, alignment: .trailing)
                        }
                        .font(.callout)
                        .padding(.vertical, Spacing.xs + 1)
                        if co.id != ov.companies.last?.id { Divider() }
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
            VStack(alignment: .leading, spacing: Spacing.m) {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 155), spacing: Spacing.m)], alignment: .leading, spacing: Spacing.s) {
                    MetricReadout(label: "Revenue", value: "\(formatDecimalString(cons.totalRevenue)) \(cons.reportingCurrency)")
                    MetricReadout(label: "Net Income", value: "\(formatDecimalString(cons.netIncome)) \(cons.reportingCurrency)")
                    MetricReadout(label: "Assets", value: "\(formatDecimalString(cons.totalAssets)) \(cons.reportingCurrency)")
                    MetricReadout(label: "Liabilities", value: "\(formatDecimalString(cons.totalLiabilities)) \(cons.reportingCurrency)")
                    MetricReadout(label: "Equity", value: "\(formatDecimalString(cons.totalEquity)) \(cons.reportingCurrency)")
                    MetricReadout(label: "CTA (3200)", value: "\(formatDecimalString(cons.ctaTotal)) \(cons.reportingCurrency)")
                    MetricReadout(
                        label: "BS Variance",
                        value: "\(formatDecimalString(cons.balanceDifference)) \(cons.reportingCurrency)",
                        tint: cons.isBalanced ? Palette.pass : Palette.fail
                    )
                }

                if !cons.entities.isEmpty {
                    Divider()
                    VStack(spacing: 0) {
                        HStack {
                            Text("Entity").frame(width: 72, alignment: .leading)
                            Text("Func. CCY").frame(width: 80, alignment: .leading)
                            Text("Avg FX").frame(width: 92, alignment: .trailing)
                            Text("Closing FX").frame(width: 92, alignment: .trailing)
                            Text("Translated Net Inc.").frame(maxWidth: .infinity, alignment: .trailing)
                            Text("Translated Assets").frame(maxWidth: .infinity, alignment: .trailing)
                            Text("Translated Liab.").frame(maxWidth: .infinity, alignment: .trailing)
                            Text("CTA Adj.").frame(width: 118, alignment: .trailing)
                        }
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                        .padding(.vertical, Spacing.xs)
                        Divider()

                        ForEach(cons.entities) { ent in
                            HStack {
                                Text(ent.company).fontWeight(.semibold).frame(width: 72, alignment: .leading)
                                Text(ent.functionalCurrency).foregroundStyle(.secondary).frame(width: 80, alignment: .leading)
                                Text(formatFxRate(ent.averageFxRate))
                                    .numberRole()
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .frame(width: 92, alignment: .trailing)
                                Text(formatFxRate(ent.closingFxRate))
                                    .numberRole()
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .frame(width: 92, alignment: .trailing)
                                Text(fmtGroupedMoney(ent.translatedNetIncome, currency: cons.reportingCurrency))
                                    .numberRole()
                                    .lineLimit(1)
                                    .frame(maxWidth: .infinity, alignment: .trailing)
                                Text(fmtGroupedMoney(ent.translatedAssets, currency: cons.reportingCurrency))
                                    .numberRole()
                                    .lineLimit(1)
                                    .frame(maxWidth: .infinity, alignment: .trailing)
                                Text(fmtGroupedMoney(ent.translatedLiabilities, currency: cons.reportingCurrency))
                                    .numberRole()
                                    .lineLimit(1)
                                    .frame(maxWidth: .infinity, alignment: .trailing)
                                Text(fmtGroupedMoney(ent.ctaAdjustment, currency: cons.reportingCurrency))
                                    .numberRole()
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .frame(width: 118, alignment: .trailing)
                            }
                            .font(.callout)
                            .padding(.vertical, Spacing.xs)
                            if ent.id != cons.entities.last?.id { Divider() }
                        }
                    }
                }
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
                    BadgePill("Spend Δ \(formatDecimalString(hsm.purchaseSpendDelta)) \(hsm.currency)", tint: hsm.purchaseSpendDelta == "0.00" ? Palette.pass : Palette.fail)
                    Spacer()
                    Text("\(hsm.eventsIngested.formatted()) events ingested")
                        .font(.callout)
                        .numberRole()
                        .foregroundStyle(.secondary)
                }

                LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: Spacing.m)], alignment: .leading, spacing: Spacing.s) {
                    MetricReadout(label: "Parts Catalog", value: "\(hsm.partsTotal) parts (\(hsm.bomEdges) edges)")
                    MetricReadout(label: "Vendors / Orders", value: "\(hsm.vendorsTotal) / \(hsm.ordersTotal)")
                    MetricReadout(label: "Computed Spend", value: "\(formatDecimalString(hsm.purchaseSpendComputed)) \(hsm.currency)")
                    MetricReadout(label: "Declared Spend", value: "\(formatDecimalString(hsm.purchaseSpendDeclared)) \(hsm.currency)")
                    MetricReadout(label: "Stock Resources", value: "\(hsm.stockResourcesTotal)")
                    MetricReadout(label: "Labor Minutes", value: "\(formatDecimalString(hsm.laborTotalMinutes)) min")
                    MetricReadout(label: "Machine Time", value: "\(formatDecimalString(hsm.machineTimeDeclaredMinutes)) min")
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

    private func plantsAndEcmCard(_ ov: ErpOverview) -> some View {
        ErpCard(title: "Global Manufacturing Footprint & Engineering Change Impact", systemImage: "globe.americas") {
            HStack(alignment: .top, spacing: Spacing.l) {
                if !ov.plants.isEmpty {
                    LazyVGrid(
                        columns: [GridItem(.adaptive(minimum: 220), spacing: Spacing.m, alignment: .topLeading)],
                        alignment: .leading,
                        spacing: Spacing.m
                    ) {
                        ForEach(ov.plants) { plant in
                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 6) {
                                    Text(plant.id)
                                        .idRole(beside: .callout)
                                        .fontWeight(.semibold)
                                        .lineLimit(1)
                                    BadgePill(plant.company, tint: Palette.marine)
                                    Text("\(plant.city), \(plant.countryIso2)")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                }
                                Text(plant.name)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            .frame(maxWidth: .infinity, alignment: .topLeading)
                            .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }

                if ov.ecm.totalEcos > 0 {
                    Divider()
                        .frame(height: 36)
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Active ECO Blast Radius")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        HStack(spacing: Spacing.s) {
                            Text("\(ov.ecm.totalEcos) ECO · \(ov.ecm.blastReports) report\(ov.ecm.blastReports == 1 ? "" : "s")")
                                .font(.callout.weight(.semibold))
                                .lineLimit(1)
                            BadgePill("\(fmtGroupedMoney(ov.ecm.totalFinancialImpact, currency: "USD")) exposure", tint: Palette.warning)
                        }
                    }
                    .fixedSize(horizontal: false, vertical: true)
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
                                    let isActive = preset.selections == model.selections
                                    Button {
                                        Task { await model.applyPreset(preset) }
                                    } label: {
                                        HStack {
                                            Image(systemName: preset.id.contains("clash") ? "exclamationmark.triangle.fill" : "checkmark.seal.fill")
                                                .foregroundStyle(preset.id.contains("clash") ? Palette.fail : Palette.pass)
                                            Text(preset.label)
                                                .fontWeight(isActive ? .semibold : .regular)
                                                .lineLimit(1)
                                            Spacer()
                                            if isActive {
                                                Image(systemName: "checkmark")
                                                    .font(.caption.weight(.bold))
                                                    .foregroundStyle(Palette.marine)
                                            }
                                        }
                                        .frame(maxWidth: .infinity)
                                    }
                                    .buttonStyle(.bordered)
                                    .tint(isActive ? Palette.marine : nil)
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
                VStack(alignment: .leading, spacing: Spacing.m) {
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
        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: Spacing.m), count: 4), spacing: Spacing.s) {
            KpiCard(title: "Selling Price", value: "\(formatDecimalString(res.sellingPrice)) \(res.currency)", subtitle: "Margin \(res.marginPct)%", tint: Palette.marine)
            KpiCard(title: "Unit Cost", value: "\(formatDecimalString(res.unitCost)) \(res.currency)", subtitle: "Mat \(formatDecimalString(res.materialCost)) + Conv \(formatDecimalString(res.conversionCost))", tint: .secondary)
            KpiCard(title: "Gross Margin", value: "\(formatDecimalString(res.grossMargin)) \(res.currency)", subtitle: "\(res.bom.count) BOM lines", tint: Palette.pass)
            KpiCard(title: "Total Lead Time", value: "\(res.leadDays) days", subtitle: "Shop \(res.shopLeadDays)d · Proc \(res.procurementLeadDays)d", tint: .secondary)
        }
    }

    private func fitChecksCard(_ checks: [ErpConfigureResult.FitCheckResult]) -> some View {
        ErpCard(title: "Live 3D Fit & Clearance Proof (\(checks.count) pairs)", systemImage: "ruler") {
            VStack(spacing: 0) {
                HStack {
                    Text("Check").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Solids").frame(width: 268, alignment: .leading)
                    Text("Measured").frame(width: 88, alignment: .trailing)
                    Text("Target").frame(width: 78, alignment: .trailing)
                    Text("Status").frame(width: 70, alignment: .trailing)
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
                            .frame(width: 268, alignment: .leading)
                        Text(String(format: "%.2f mm", c.gapMm))
                            .numberRole()
                            .foregroundStyle(c.passed ? Color.primary : Palette.fail)
                            .frame(width: 88, alignment: .trailing)
                        Text(String(format: "≥ %.1f mm", c.targetMinGapMm))
                            .numberRole()
                            .foregroundStyle(.secondary)
                            .frame(width: 78, alignment: .trailing)
                        HStack(spacing: 4) {
                            Image(systemName: c.passed ? "checkmark.circle.fill" : "xmark.circle.fill")
                                .foregroundStyle(c.passed ? Palette.pass : Palette.fail)
                            Text(c.passed ? "Pass" : "Fail")
                        }
                        .frame(width: 70, alignment: .trailing)
                    }
                    .font(.callout)
                    .padding(.vertical, 3)
                    if c.id != checks.last?.id { Divider() }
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
                    Text("Extended").frame(width: 110, alignment: .trailing)
                    Text("Lead").frame(width: 52, alignment: .trailing)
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
                        Text("\(formatDecimalString(line.extendedCost)) \(line.currency)").numberRole().frame(width: 110, alignment: .trailing)
                        Text("\(line.leadTimeDays)d").numberRole().foregroundStyle(.secondary).frame(width: 52, alignment: .trailing)
                    }
                    .font(.callout)
                    .padding(.vertical, 3)
                    if line.id != res.bom.last?.id { Divider() }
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
                    .padding(.vertical, 3)
                    if op.id != ops.last?.id { Divider() }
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
            .padding(.bottom, 24)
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
                                MetricReadout(label: "Subledger Total", value: fmtGroupedMoney(rec.subledgerTotalValue, currency: co.currency))
                                MetricReadout(label: "GL 1300 Raw", value: fmtGroupedMoney(rec.glRaw1300))
                                MetricReadout(label: "GL 1310 WIP", value: fmtGroupedMoney(rec.glWip1310))
                                MetricReadout(label: "GL 1320 FG", value: fmtGroupedMoney(rec.glFg1320))
                                MetricReadout(label: "GL 1330 Q-Stock", value: fmtGroupedMoney(rec.glQStock1330))
                                MetricReadout(label: "GL 1340 Quar.", value: fmtGroupedMoney(rec.glQuarantine1340))
                                MetricReadout(label: "GL 1390 Transit", value: fmtGroupedMoney(rec.glInTransit1390))
                                MetricReadout(
                                    label: "GL Variance",
                                    value: fmtGroupedMoney(rec.difference),
                                    tint: rec.isReconciled ? Palette.pass : Palette.fail
                                )
                            }

                            Divider()

                            HStack(spacing: Spacing.l) {
                                MetricReadout(label: "Unrestricted", value: formatDecimalString(co.bucketTotals.unrestrictedQty))
                                MetricReadout(label: "Reserved", value: formatDecimalString(co.bucketTotals.reservedQty))
                                MetricReadout(label: "Available", value: formatDecimalString(co.bucketTotals.availableQty))
                                MetricReadout(label: "Q-Stock (ETO)", value: formatDecimalString(co.bucketTotals.qStockQty))
                                MetricReadout(label: "Quarantine", value: formatDecimalString(co.bucketTotals.quarantineQty))
                                MetricReadout(label: "In-Transit", value: formatDecimalString(co.bucketTotals.inTransitQty))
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
                                        Text("Valuation").frame(width: 132, alignment: .trailing)
                                    }
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(.secondary)
                                    .padding(.vertical, Spacing.xs)
                                    Divider()

                                    ForEach(co.positions.prefix(40)) { pos in
                                        let bucketInfo = formatStockBucket(pos.bucket)
                                        HStack {
                                            Text(pos.partId).idRole(beside: .callout).frame(maxWidth: .infinity, alignment: .leading)
                                            Text("\(pos.plant)/\(pos.storageLocation)").font(.callout).foregroundStyle(.secondary).frame(width: 120, alignment: .leading)
                                            HStack(spacing: 4) {
                                                BadgePill(bucketInfo.label, tint: bucketInfo.tint)
                                                if let wbs = pos.wbsId ?? bucketInfo.wbs, !wbs.isEmpty {
                                                    Text(wbs)
                                                        .idRole(beside: .caption2)
                                                        .lineLimit(1)
                                                }
                                            }
                                            .frame(width: 145, alignment: .leading)
                                            Text("\(formatDecimalString(pos.onHand)) \(pos.unit)").numberRole().frame(width: 78, alignment: .trailing)
                                            Text(formatDecimalString(pos.available)).numberRole().frame(width: 78, alignment: .trailing)
                                            Text(fmtGroupedMoney(pos.totalValue, currency: pos.currency))
                                                .numberRole()
                                                .lineLimit(1)
                                                .frame(width: 132, alignment: .trailing)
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
                            MetricReadout(label: "Planned Spend", value: fmtGroupedMoney(report.totalPlannedSpend))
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
                                let peakPct = Double(wc.peakFiniteLoadPct) ?? (wc.peakLoadFraction * 100.0)
                                let isHighLoad = peakPct >= 90.0
                                let barTint = workCenterLoadTint(
                                    peakFiniteLoadPct: wc.peakFiniteLoadPct,
                                    overloadedDays: wc.overloadedDays
                                )
                                VStack(alignment: .leading, spacing: 4) {
                                    HStack(spacing: Spacing.s) {
                                        Text("\(wc.workCenterId) — \(wc.name)")
                                            .font(.callout.weight(.medium))
                                        Spacer()
                                        Text("Peak \(wc.peakFiniteLoadPct)% · Avg \(wc.avgFiniteUtilizationPct)%")
                                            .font(isHighLoad || wc.overloadedDays > 0 ? .callout.weight(.semibold) : .callout)
                                            .numberRole()
                                            .foregroundStyle(
                                                wc.overloadedDays > 0
                                                    ? Palette.fail
                                                    : (isHighLoad ? Palette.warning : .secondary)
                                            )
                                        if wc.overloadedDays > 0 {
                                            BadgePill("\(wc.overloadedDays)d overloaded", tint: Palette.fail)
                                        } else if peakPct >= 99.5 {
                                            BadgePill("Bottleneck", tint: Palette.warning)
                                        } else if isHighLoad {
                                            BadgePill("High Load", tint: Palette.warning)
                                        }
                                    }
                                    ProgressView(value: min(wc.peakLoadFraction, 1.0))
                                        .tint(barTint)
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
            VStack(alignment: .leading, spacing: Spacing.m) {
                auditKpiStrip(report)
                HStack(alignment: .top, spacing: Spacing.l) {
                    sapCard(report.sap)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                    complianceCard(report.compliance)
                        .frame(width: 530, alignment: .top)
                        .frame(maxHeight: .infinity, alignment: .top)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .padding(Spacing.l)
        }
    }

    private func auditKpiStrip(_ report: ErpAuditReport) -> some View {
        let sap = report.sap
        let comp = report.compliance
        let countries = Set(comp.artifacts.map { String($0.jurisdiction.prefix(2)).uppercased() }).sorted().joined(separator: " · ")
        return LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: Spacing.m), count: 4), spacing: Spacing.m) {
            KpiCard(
                title: "SAP discrepancies",
                value: "\(sap.summary.totalAnomalies)",
                subtitle: "\(sap.summary.criticalCount) critical · \(sap.summary.errorCount) error · \(sap.summary.warningCount) warning",
                tint: sap.summary.criticalCount > 0 ? Palette.fail : Palette.warning
            )
            KpiCard(
                title: "Cross-ERP Rescue STO Plans",
                value: "\(sap.summary.rescuePlanCount)",
                subtitle: sap.summary.rescuePlanCount > 0 ? "Rescues \(sap.summary.totalRescuedQty) units across S/4 → B1" : "No regional stockouts",
                tint: Palette.marine
            )
            KpiCard(
                title: "7-Country Statutory Compliance",
                value: "\(comp.passedCount)/\(comp.totalCount) Valid",
                subtitle: comp.failedCount == 0 ? "\(countries.isEmpty ? "US·DE·MX·FR·IT·BR·IN" : countries) verified" : "\(comp.failedCount) failed validation",
                tint: comp.failedCount == 0 ? Palette.pass : Palette.fail
            )
            KpiCard(
                title: "Audit Engine Mode",
                value: sap.source == "live_csv" ? "Live S/4 + B1 CSVs" : sap.source.capitalized,
                subtitle: "xmllint XSD + jsonschema + OpenSSL",
                tint: Palette.marine
            )
        }
    }

    private func prioritizedAnomalies(for sap: ErpAuditReport.SapAudit) -> [ErpAuditReport.SapAudit.Anomaly] {
        model.filteredSapAnomalies.sorted { lhs, rhs in
            let rank: (ErpAuditReport.SapAudit.Anomaly) -> Int = { a in
                if a.hasRescuePlan || a.rescuePlan != nil { return 0 }
                switch a.severity.lowercased() {
                case "critical": return 1
                case "error": return 2
                default: return 3
                }
            }
            return rank(lhs) < rank(rhs)
        }
    }

    private func displayFormat(_ raw: String) -> String {
        formatComplianceDisplayTitle(raw)
    }

    private func fiscalIdentifierLabel(for jurisdiction: String) -> String {
        switch String(jurisdiction.prefix(2)).uppercased() {
        case "BR": "Chave de Acesso"
        case "IN": "NIC IRN"
        case "MX": "SAT UUID"
        default: "Fiscal ID"
        }
    }

    private func prioritizedArtifacts(from artifacts: [ErpAuditReport.ComplianceAudit.Artifact]) -> [ErpAuditReport.ComplianceAudit.Artifact] {
        // Surface verified on-disk artifacts across all 7 jurisdictions (US, DE, MX, FR, IT, BR, IN).
        let order: (ErpAuditReport.ComplianceAudit.Artifact) -> (Int, Int, String) = { art in
            let hasPathRank = art.path != nil ? 0 : 1
            let name = art.filename.lowercased()
            let jur = String(art.jurisdiction.prefix(2)).uppercased()
            let kindRank: Int
            if jur == "FR" && name.contains("facturx") { kindRank = 0 }
            else if jur == "IT" { kindRank = 1 }
            else if jur == "BR" { kindRank = 2 }
            else if jur == "IN" { kindRank = 3 }
            else if jur == "MX" && name.contains("pagos") { kindRank = 4 }
            else if jur == "MX" && art.fiscalUuid != nil && name.contains("domestic") { kindRank = 5 }
            else if jur == "DE" && name.contains("xrechnung") { kindRank = 6 }
            else if jur == "US" && name.contains("return") { kindRank = 7 }
            else if jur == "FR" && name.contains("fec") { kindRank = 8 }
            else if jur == "MX" && name.contains("cancel") { kindRank = 9 }
            else if jur == "DE" && name.contains("peppol") { kindRank = 10 }
            else if jur == "DE" && name.contains("gobd") { kindRank = 11 }
            else { kindRank = 12 }
            return (hasPathRank, kindRank, art.filename)
        }
        return artifacts.sorted { order($0) < order($1) }
    }

    private func sapCard(_ sap: ErpAuditReport.SapAudit) -> some View {
        @Bindable var model = model
        let rescuePlans: [ErpAuditReport.SapAudit.RescuePlan] = sap.rescuePlans.isEmpty
            ? sap.anomalies.compactMap(\.rescuePlan)
            : sap.rescuePlans
        let items = prioritizedAnomalies(for: sap)

        return ErpCard(title: "SAP S/4HANA + Business One (B1) Shadow-Diff Audit", systemImage: "exclamationmark.shield") {
            VStack(alignment: .leading, spacing: Spacing.s) {
                HStack(spacing: Spacing.s) {
                    Text("\(items.count) of \(sap.summary.totalAnomalies) findings")
                        .font(.callout)
                        .foregroundStyle(.secondary)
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

                if !rescuePlans.isEmpty {
                    ForEach(rescuePlans) { plan in
                        VStack(alignment: .leading, spacing: 3) {
                            HStack(spacing: Spacing.s) {
                                Image(systemName: "arrow.triangle.branch")
                                    .foregroundStyle(Palette.marine)
                                Text("Automated Cross-ERP Rescue STO Plan · \(plan.b1DocNum)")
                                    .font(.callout.weight(.semibold))
                                    .foregroundStyle(Palette.marine)
                                Spacer()
                                BadgePill("Rescued \(plan.rescuedQty)/\(plan.shortfallQty) \(plan.unit)", tint: Palette.pass)
                            }
                            Text("Customer \(plan.customerCode) at \(plan.b1Entity)/\(plan.b1Plant) short \(plan.shortfallQty) \(plan.unit) of \(plan.canonicalPartId) (local avail \(plan.localAvailableQty))")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            ForEach(plan.legs) { leg in
                                Text("↳ Transfer \(leg.transferQty) \(leg.unit) \(leg.canonicalPartId): \(leg.fromCompany)/\(leg.fromPlant) (\(leg.fromStorageLocation)) → \(leg.toCompany)/\(leg.toPlant) (\(leg.toWarehouse)) · \(leg.estimatedLeadDays)d lead")
                                    .font(.caption.weight(.medium))
                                    .numberRole()
                            }
                        }
                        .padding(Spacing.s)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Palette.marine.opacity(0.09), in: .rect(cornerRadius: 8))
                        .overlay(
                            RoundedRectangle(cornerRadius: 8)
                                .strokeBorder(Palette.marine.opacity(0.28), lineWidth: 1)
                        )
                    }
                }

                if items.isEmpty {
                    Text(sap.source == "none"
                        ? "No SAP S/4 or B1 CSV extracts found in this workspace."
                        : "No anomalies match the selected severity filter.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    Divider()
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: Spacing.s) {
                            ForEach(items) { anomaly in
                                VStack(alignment: .leading, spacing: 3) {
                                    HStack(spacing: 6) {
                                        BadgePill(
                                            anomaly.severity.uppercased(),
                                            tint: anomaly.severity == "critical" ? Palette.fail : (anomaly.severity == "error" ? Palette.warning : .secondary)
                                        )
                                        BadgePill(anomaly.categoryLabel, tint: Palette.marine)
                                        Text(anomaly.code)
                                            .idRole(beside: .caption)
                                            .lineLimit(1)
                                        Spacer()
                                        Text(anomaly.entities.joined(separator: " · "))
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                    Text(anomaly.description)
                                        .font(.callout)
                                        .fixedSize(horizontal: false, vertical: true)
                                    Text("Remediation: \(anomaly.remediation)")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .fixedSize(horizontal: false, vertical: true)
                                }
                                if anomaly.id != items.last?.id { Divider() }
                            }
                        }
                        .padding(.trailing, Spacing.xs)
                    }
                }
            }
            .frame(maxHeight: .infinity, alignment: .top)
        }
    }

    private func complianceCard(_ comp: ErpAuditReport.ComplianceAudit) -> some View {
        let supportedOrder = comp.jurisdictionsSupported ?? ["US", "DE", "MX", "FR", "IT", "BR", "IN"]
        let groupedMap: [String: (Int, Int)] = Dictionary(grouping: comp.artifacts) {
            String($0.jurisdiction.prefix(2)).uppercased()
        }.mapValues { list in (list.filter(\.valid).count, list.count) }
        let groupedCounts: [(String, Int, Int)] = supportedOrder.compactMap { code in
            if let pair = groupedMap[code] {
                return (code, pair.0, pair.1)
            }
            return nil
        } + groupedMap
            .filter { !supportedOrder.contains($0.key) }
            .map { ($0.key, $0.value.0, $0.value.1) }
            .sorted { $0.0 < $1.0 }
        let activeFilter = model.complianceCountryFilter.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        let isFiltered = !activeFilter.isEmpty && activeFilter != "ALL"
        let ordered = prioritizedArtifacts(from: model.filteredComplianceArtifacts)

        return ErpCard(title: "7-Country Statutory Compliance (US · DE · MX · FR · IT · BR · IN)", systemImage: "doc.badge.checkmark") {
            VStack(alignment: .leading, spacing: Spacing.s) {
                FlowWrapLayout(spacing: 6, lineSpacing: 6) {
                    FilterChipButton(
                        title: "All \(comp.passedCount)/\(comp.totalCount)",
                        tint: Palette.marine,
                        isSelected: !isFiltered
                    ) {
                        model.selectComplianceCountry("ALL")
                    }
                    .help("Show statutory compliance artifacts for all jurisdictions")

                    ForEach(groupedCounts, id: \.0) { jur, passed, total in
                        FilterChipButton(
                            title: "\(jur) \(passed)/\(total)",
                            tint: passed == total ? Palette.pass : Palette.fail,
                            isSelected: activeFilter == jur
                        ) {
                            model.selectComplianceCountry(jur)
                        }
                        .help("Filter compliance artifacts by \(jur) (\(passed) of \(total) valid)")
                    }
                }

                if isFiltered {
                    HStack(spacing: Spacing.s) {
                        Text("Showing \(ordered.count) of \(comp.totalCount) artifacts for \(activeFilter)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Spacer()
                        Button("Show All") {
                            model.selectComplianceCountry("ALL")
                        }
                        .buttonStyle(.link)
                        .font(.caption.weight(.medium))
                    }
                }

                if ordered.isEmpty {
                    Text(
                        comp.artifacts.isEmpty
                            ? "No statutory compliance artifacts found under `compliance/` in this workspace."
                            : "No statutory compliance artifacts match jurisdiction \(activeFilter)."
                    )
                    .font(.callout)
                    .foregroundStyle(.secondary)
                } else {
                    Divider()
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: Spacing.s) {
                            ForEach(ordered) { art in
                                HStack(alignment: .top, spacing: Spacing.s) {
                                    Image(systemName: art.valid ? "checkmark.seal.fill" : "xmark.seal.fill")
                                        .font(.body)
                                        .foregroundStyle(art.valid ? Palette.pass : Palette.fail)
                                        .padding(.top, 2)

                                    VStack(alignment: .leading, spacing: 2) {
                                        HStack(spacing: 6) {
                                            BadgePill(art.jurisdiction, tint: Palette.marine)
                                            Text(displayFormat(art.format))
                                                .font(.callout.weight(.semibold))
                                                .lineLimit(1)
                                            Text("(\(art.company))")
                                                .font(.caption)
                                                .foregroundStyle(.secondary)
                                        }
                                        HStack(spacing: 6) {
                                            Text(art.invoiceId)
                                                .idRole(beside: .caption)
                                                .lineLimit(1)
                                            Text("· \(art.filename)")
                                                .font(.caption)
                                                .foregroundStyle(.secondary)
                                                .lineLimit(1)
                                        }
                                        Text(art.validator)
                                            .font(.caption2.monospaced())
                                            .foregroundStyle(.secondary)
                                            .lineLimit(1)
                                        if let uuid = art.fiscalUuid {
                                            Text("\(fiscalIdentifierLabel(for: art.jurisdiction)): \(uuid)")
                                                .font(.caption2.monospaced())
                                                .foregroundStyle(Palette.marine)
                                                .textSelection(.enabled)
                                                .lineLimit(1)
                                        }
                                        ForEach(art.errors, id: \.self) { err in
                                            Text(err)
                                                .font(.caption)
                                                .foregroundStyle(Palette.fail)
                                        }
                                    }

                                    Spacer(minLength: 4)

                                    if let path = art.path {
                                        Button("Reveal") {
                                            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
                                        }
                                        .buttonStyle(.bordered)
                                        .controlSize(.mini)
                                    }
                                }
                                if art.id != ordered.last?.id { Divider() }
                            }
                        }
                        .padding(.trailing, Spacing.xs)
                    }
                }
            }
            .frame(maxHeight: .infinity, alignment: .top)
        }
    }
}

// MARK: - 5. Agentic Copilots, Human Approval Queue & Printable PDF / PDF/A-3b Export

private struct CopilotsDocsSectionView: View {
    let model: ErpWorkbenchModel

    var body: some View {
        switch model.copilots {
        case .loading:
            Waiting("Loading ApprovalQueue & Printable PDF / PDF/A-3b catalog…")
        case .failed(let error):
            FailureState("Couldn't load Copilots & Printable Docs", error: error) {
                Task { await model.loadCopilots(refresh: true) }
            }
        case .loaded(let report):
            VStack(alignment: .leading, spacing: Spacing.m) {
                copilotsKpiStrip(report)
                HStack(alignment: .top, spacing: Spacing.l) {
                    approvalQueueCard(report)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                    printableDocsCard(report)
                        .frame(width: 540, alignment: .top)
                        .frame(maxHeight: .infinity, alignment: .top)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .padding(Spacing.l)
        }
    }

    private func copilotsKpiStrip(_ report: ErpCopilotsReport) -> some View {
        let s = report.summary
        return LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: Spacing.m), count: 4), spacing: Spacing.m) {
            KpiCard(
                title: "Human Approval Queue",
                value: "\(s.pendingApproval) Pending",
                subtitle: "\(s.total) total proposals · \(report.sourceDisplayName)",
                tint: s.pendingApproval > 0 ? Palette.warning : Palette.pass
            )
            KpiCard(
                title: "RBAC Guardrail",
                value: report.rbac.humanApprovalRequired && !report.rbac.agentCanApprove ? "Human Gated" : "Open",
                subtitle: "Role::Agent cannot approve or execute",
                tint: Palette.marine
            )
            KpiCard(
                title: "Queue Lifecycle",
                value: "\(s.approved) Appr · \(s.executed) Exec",
                subtitle: "\(s.rejected) rejected · idempotent replay",
                tint: s.executed > 0 || s.approved > 0 ? Palette.pass : .secondary
            )
            KpiCard(
                title: "Printable PDF / PDF/A-3b",
                value: "\(report.documents.count) Templates",
                subtitle: "Pure-Rust PDF 1.7 + Hybrid Factur-X + QR",
                tint: Palette.marine
            )
        }
    }

    private func approvalQueueCard(_ report: ErpCopilotsReport) -> some View {
        @Bindable var model = model
        let items = model.filteredCopilotProposals

        return ErpCard(title: "Agentic Copilots & Human Approval Queue", systemImage: "person.badge.shield.checkmark") {
            VStack(alignment: .leading, spacing: Spacing.s) {
                HStack(spacing: Spacing.s) {
                    BadgePill(report.rbac.policyLabel, tint: Palette.marine)
                    BadgePill(
                        report.sourceDisplayName,
                        tint: report.source == "event_store" ? Palette.pass : Palette.warning
                    )
                    Spacer()
                    Button {
                        Task { await model.loadCopilots(refresh: true, dryRunPreview: true) }
                    } label: {
                        Label("Run Dry-Run Preview", systemImage: "play.circle")
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }

                HStack(spacing: Spacing.s) {
                    Text("\(items.count) of \(report.summary.total) proposals")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                    Spacer()
                    Picker("Status", selection: $model.copilotStatusFilter) {
                        Text("All").tag("all")
                        Text("Pending").tag("pending_approval")
                        Text("Approved").tag("approved")
                        Text("Executed").tag("executed")
                        Text("Rejected").tag("rejected")
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .frame(width: 320)
                }

                if items.isEmpty {
                    Text("No copilot proposals match this filter. Click Run Dry-Run Preview or run copilots via bomcad serve to inspect live proposals.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .padding(.top, Spacing.xs)
                } else {
                    Divider()
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: Spacing.s) {
                            ForEach(items) { prop in
                                let isExpanded = model.expandedProposalIds.contains(prop.id)
                                let isActionable = prop.status == "pending_approval" || prop.status == "approved"
                                VStack(alignment: .leading, spacing: 6) {
                                    HStack(spacing: 6) {
                                        BadgePill(prop.severity.uppercased(), tint: severityTint(prop.severity))
                                        BadgePill(prop.statusDisplayName, tint: statusTint(prop.status))
                                        BadgePill(prop.copilotDisplayName, tint: Palette.marine)
                                        Spacer()
                                        Text([prop.company, prop.plant].compactMap { $0 }.joined(separator: " / "))
                                            .font(.caption.monospaced())
                                            .foregroundStyle(.secondary)
                                    }
                                    Text(prop.title)
                                        .font(.callout.weight(.semibold))
                                        .fixedSize(horizontal: false, vertical: true)
                                    Text(prop.summary)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .fixedSize(horizontal: false, vertical: true)
                                    HStack(spacing: Spacing.s) {
                                        Label("Action: \(prop.actionDisplayName)", systemImage: "bolt.shield")
                                            .font(.caption2.weight(.medium))
                                            .foregroundStyle(.secondary)
                                        Text("·")
                                            .foregroundStyle(.tertiary)
                                        Label(
                                            "Human Role: \(prop.requiredHumanRoles.map(\.capitalized).joined(separator: " / "))",
                                            systemImage: "person.fill.checkmark"
                                        )
                                        .font(.caption2.weight(.medium))
                                        .foregroundStyle(Palette.marine)
                                        Spacer()
                                        Text(prop.id)
                                            .idRole(beside: .caption2)
                                            .lineLimit(1)
                                    }
                                    if let decider = prop.decidedBy {
                                        Text("Decided by \(decider)\(prop.decisionNote.map { " — \($0)" } ?? "")")
                                            .font(.caption2)
                                            .foregroundStyle(prop.status == "rejected" ? Palette.fail : Palette.pass)
                                    }
                                    if let execBy = prop.executedBy {
                                        Text("Executed idempotently by \(execBy)")
                                            .font(.caption2)
                                            .foregroundStyle(Palette.pass)
                                    }

                                    HStack(spacing: Spacing.s) {
                                        Button {
                                            withAnimation(.easeInOut(duration: 0.16)) {
                                                model.toggleProposalEvidence(prop.id)
                                            }
                                        } label: {
                                            HStack(spacing: 4) {
                                                Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                                                    .font(.caption2.weight(.semibold))
                                                Image(systemName: "doc.text.magnifyingglass")
                                                Text(isExpanded ? "Hide Evidence" : "Inspect Evidence")
                                            }
                                        }
                                        .buttonStyle(.bordered)
                                        .controlSize(.small)

                                        Spacer(minLength: Spacing.s)

                                        Button {
                                            Task {
                                                let outcome = await ErpBrowserLauncher.openWorkbench(workspace: model.workspacePath)
                                                if case .needsManualLaunch(let url, let cmd) = outcome {
                                                    model.browserLaunchNotice = (url, cmd)
                                                }
                                            }
                                        } label: {
                                            Label(
                                                isActionable
                                                    ? "Open in Browser Workbench to Approve/Execute"
                                                    : "Open in Browser Workbench",
                                                systemImage: "globe"
                                            )
                                        }
                                        .buttonStyle(.borderedProminent)
                                        .tint(Palette.marine)
                                        .controlSize(.small)
                                        .help("Open the browser ERP workbench to review, approve, or execute this proposal under human RBAC")
                                    }
                                    .padding(.top, 2)

                                    if isExpanded {
                                        proposalEvidencePanel(prop, rbac: report.rbac)
                                    }
                                }
                                .padding(.vertical, 4)
                                if prop.id != items.last?.id { Divider() }
                            }
                        }
                        .padding(.trailing, Spacing.xs)
                    }
                }
            }
            .frame(maxHeight: .infinity, alignment: .top)
        }
    }

    private func printableDocsCard(_ report: ErpCopilotsReport) -> some View {
        ErpCard(title: "Printable PDF / Hybrid PDF/A-3b / QR Traveler", systemImage: "doc.richtext") {
            VStack(alignment: .leading, spacing: Spacing.s) {
                if let exported = model.lastExportedPdf {
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: Spacing.s) {
                            Image(systemName: "checkmark.seal.fill")
                                .foregroundStyle(Palette.pass)
                            Text(exported.title ?? exported.kind)
                                .font(.callout.weight(.semibold))
                                .lineLimit(1)
                            Spacer()
                            BadgePill("\(ByteCountFormatter.string(fromByteCount: Int64(exported.bytes), countStyle: .file))", tint: Palette.pass)
                        }
                        HStack(spacing: Spacing.s) {
                            if let xml = exported.embeddedXmlName {
                                BadgePill("PDF/A-3b · \(xml)", tint: Palette.marine)
                            }
                            Text(URL(fileURLWithPath: exported.path).lastPathComponent)
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                            Spacer()
                            Button("Preview") {
                                NSWorkspace.shared.open(URL(fileURLWithPath: exported.path))
                            }
                            .buttonStyle(.borderedProminent)
                            .tint(Palette.marine)
                            .controlSize(.mini)
                            Button("Reveal") {
                                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: exported.path)])
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.mini)
                        }
                    }
                    .padding(Spacing.s)
                    .background(Palette.pass.opacity(0.09), in: .rect(cornerRadius: 8))
                    .overlay(
                        RoundedRectangle(cornerRadius: 8)
                            .strokeBorder(Palette.pass.opacity(0.30), lineWidth: 1)
                    )
                }

                if let exportErr = model.pdfExportError {
                    Label(exportErr, systemImage: "exclamationmark.triangle.fill")
                        .font(.caption)
                        .foregroundStyle(Palette.fail)
                }

                Divider()

                ScrollView {
                    LazyVStack(alignment: .leading, spacing: Spacing.s) {
                        ForEach(report.documents) { doc in
                            let isExporting = model.exportingPdfKind == doc.kind
                            let display = formatPrintableDocumentDisplay(doc)
                            VStack(alignment: .leading, spacing: 4) {
                                HStack(spacing: 6) {
                                    Image(systemName: doc.isHybridPdfA3 ? "doc.badge.gearshape.fill" : (doc.kind == "traveler" ? "qrcode" : "doc.fill"))
                                        .foregroundStyle(doc.isHybridPdfA3 ? Palette.pass : Palette.marine)
                                    Text(display.title)
                                        .font(.callout.weight(.semibold))
                                        .lineLimit(1)
                                    Spacer(minLength: Spacing.s)
                                    BadgePill(
                                        doc.isHybridPdfA3 ? "PDF/A-3b" : "PDF 1.7",
                                        tint: doc.isHybridPdfA3 ? Palette.pass : Palette.marine
                                    )
                                    .layoutPriority(1)
                                }
                                Text(doc.subtitle)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .fixedSize(horizontal: false, vertical: true)

                                HStack(spacing: Spacing.s) {
                                    Text(display.referenceLine)
                                        .idRole(beside: .caption2)
                                        .textSelection(.enabled)
                                        .lineLimit(1)
                                    if let xml = doc.embeddedXmlName {
                                        BadgePill("XML: \(xml)", tint: Palette.pass)
                                    }
                                    Spacer(minLength: Spacing.xs)
                                    if isExporting {
                                        ProgressView()
                                            .controlSize(.small)
                                    } else {
                                        Button {
                                            Task {
                                                await model.exportPdf(kind: doc.kind, openInPreview: true, revealInFinder: false)
                                            }
                                        } label: {
                                            Label(doc.isHybridPdfA3 ? "Export PDF/A-3b" : (doc.kind == "traveler" ? "QR Traveler" : "Generate & Open"), systemImage: "doc.viewfinder")
                                        }
                                        .buttonStyle(.borderedProminent)
                                        .tint(doc.isHybridPdfA3 ? Palette.pass : Palette.marine)
                                        .controlSize(.small)
                                        .layoutPriority(1)

                                        Button {
                                            Task {
                                                await model.exportPdf(kind: doc.kind, openInPreview: false, revealInFinder: true)
                                            }
                                        } label: {
                                            Label("Reveal", systemImage: "folder")
                                        }
                                        .buttonStyle(.bordered)
                                        .controlSize(.small)
                                        .layoutPriority(1)
                                    }
                                }
                            }
                            .padding(.vertical, 3)
                            if doc.id != report.documents.last?.id { Divider() }
                        }
                    }
                    .padding(.trailing, Spacing.xs)
                }
            }
            .frame(maxHeight: .infinity, alignment: .top)
        }
    }

    private func proposalEvidencePanel(_ prop: ErpCopilotsReport.Proposal, rbac: ErpCopilotsReport.RbacPolicy) -> some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            HStack(spacing: Spacing.s) {
                Label("Proposal Evidence & Audit Trail", systemImage: "shield.lefthalf.filled")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Palette.marine)
                Spacer()
                if rbac.humanApprovalRequired && !rbac.agentCanApprove {
                    BadgePill("Human Approval Required", tint: Palette.marine)
                }
            }

            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: Spacing.m, verticalSpacing: 4) {
                GridRow {
                    Text("Action Kind")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.secondary)
                    HStack(spacing: 6) {
                        Text(prop.actionDisplayName)
                            .font(.caption.weight(.medium))
                        Text(prop.actionKind)
                            .idRole(beside: .caption2)
                            .textSelection(.enabled)
                    }
                }
                GridRow {
                    Text("Proposed By")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.secondary)
                    Text(prop.proposedByActor)
                        .font(.caption.monospaced())
                        .textSelection(.enabled)
                }
                GridRow {
                    Text("Proposed At")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.secondary)
                    Text(prop.proposedAt)
                        .font(.caption.monospaced())
                        .textSelection(.enabled)
                }
                GridRow {
                    Text("Required Roles")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.secondary)
                    FlowWrapLayout(spacing: 4, lineSpacing: 4) {
                        ForEach(prop.requiredHumanRoles, id: \.self) { role in
                            BadgePill(role.capitalized, tint: Palette.marine)
                        }
                    }
                }
                GridRow {
                    Text("Proposal ID")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.secondary)
                    Text(prop.id)
                        .font(.caption2.monospaced())
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                }
                if let decider = prop.decidedBy {
                    GridRow {
                        Text("Decision")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(.secondary)
                        Text("\(decider)\(prop.decidedAt.map { " · \($0)" } ?? "")\(prop.decisionNote.map { " — \($0)" } ?? "")")
                            .font(.caption)
                            .foregroundStyle(prop.status == "rejected" ? Palette.fail : Palette.pass)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                if let execBy = prop.executedBy {
                    GridRow {
                        Text("Execution")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(.secondary)
                        Text("\(execBy)\(prop.executedAt.map { " · \($0)" } ?? "")")
                            .font(.caption)
                            .foregroundStyle(Palette.pass)
                    }
                }
            }

            Divider()

            VStack(alignment: .leading, spacing: 2) {
                Text("Full Summary")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.secondary)
                Text(prop.summary)
                    .font(.caption)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }

            Label(rbac.policyLabel, systemImage: "lock.shield")
                .font(.caption2)
                .foregroundStyle(.secondary)
        }
        .padding(Spacing.s)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.background, in: .rect(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .strokeBorder(Palette.marine.opacity(0.22), lineWidth: 1)
        )
    }

    private func severityTint(_ severity: String) -> Color {
        switch severity.lowercased() {
        case "critical": Palette.fail
        case "high": Palette.warning
        case "warning": Palette.warning
        default: .secondary
        }
    }

    private func statusTint(_ status: String) -> Color {
        switch status.lowercased() {
        case "pending_approval": Palette.warning
        case "approved": Palette.marine
        case "executed": Palette.pass
        case "rejected": Palette.fail
        default: .secondary
        }
    }
}

// MARK: - Exact-Precision Decimal, FX, Compliance & Document Formatting

/// Formats an FX rate cleanly to 4 decimal places (`0.0538`, `1.1250`, `1.0000`).
func formatFxRate(_ raw: String) -> String {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty,
        let dec = Decimal(string: trimmed, locale: Locale(identifier: "en_US_POSIX"))
    else { return raw }
    let nf = NumberFormatter()
    nf.locale = Locale(identifier: "en_US_POSIX")
    nf.numberStyle = .decimal
    nf.usesGroupingSeparator = false
    nf.decimalSeparator = "."
    nf.minimumIntegerDigits = 1
    nf.minimumFractionDigits = 4
    nf.maximumFractionDigits = 4
    nf.roundingMode = .halfUp
    return nf.string(from: NSDecimalNumber(decimal: dec)) ?? trimmed
}

/// Formats a monetary amount with `,` thousand separators and exactly 2 fractional digits.
func fmtGroupedMoney(_ raw: String, currency: String? = nil) -> String {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return raw }
    let formatted: String
    if let dec = Decimal(string: trimmed, locale: Locale(identifier: "en_US_POSIX")) {
        let nf = NumberFormatter()
        nf.locale = Locale(identifier: "en_US_POSIX")
        nf.numberStyle = .decimal
        nf.usesGroupingSeparator = true
        nf.groupingSeparator = ","
        nf.decimalSeparator = "."
        nf.minimumIntegerDigits = 1
        nf.minimumFractionDigits = 2
        nf.maximumFractionDigits = 2
        nf.roundingMode = .halfUp
        formatted = nf.string(from: NSDecimalNumber(decimal: dec)) ?? formatDecimalString(trimmed)
    } else {
        formatted = formatDecimalString(trimmed)
    }
    if let currency, !currency.isEmpty {
        return "\(formatted) \(currency)"
    }
    return formatted
}

/// Formats a raw MATDOC stock bucket identifier into a human-readable badge label and semantic tint.
func formatStockBucket(_ raw: String) -> (label: String, tint: Color, wbs: String?) {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    let lower = trimmed.lowercased()
    if lower == "unrestricted" {
        return ("Unrestricted", Palette.pass, nil)
    }
    if lower == "q_stock" || lower == "project_q_stock" {
        return ("Q-Stock", Palette.marine, nil)
    }
    if lower.hasPrefix("project_q_stock:") || lower.hasPrefix("q_stock:") {
        let wbs = trimmed.split(separator: ":", maxSplits: 1).dropFirst().first.map(String.init)
        return ("Q-Stock", Palette.marine, wbs)
    }
    if lower == "quarantine" {
        return ("Quarantine", Palette.fail, nil)
    }
    if lower == "in_transit" || lower == "intransit" || lower == "in-transit" {
        return ("In-Transit", Palette.warning, nil)
    }
    if lower == "blocked" {
        return ("Blocked", Palette.fail, nil)
    }
    if lower == "reserved" {
        return ("Reserved", Palette.marine, nil)
    }
    let fallback = trimmed
        .split(whereSeparator: { $0 == "_" || $0 == "-" })
        .map { $0.prefix(1).uppercased() + $0.dropFirst().lowercased() }
        .joined(separator: " ")
    return (fallback.isEmpty ? raw : fallback, .secondary, nil)
}

/// Color-codes APS work center utilization bars: teal (< 90%), amber/orange (>= 90%), red (overloaded days > 0).
func workCenterLoadTint(peakFiniteLoadPct: String, overloadedDays: Int) -> Color {
    if overloadedDays > 0 { return Palette.fail }
    let peak = Double(peakFiniteLoadPct.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
    return peak >= 90.0 ? Palette.warning : Palette.marine
}

/// Formats statutory compliance format slugs into crisp human-readable titles.
func formatComplianceDisplayTitle(_ raw: String) -> String {
    let cleaned = raw.trimmingCharacters(in: CharacterSet(charactersIn: "\" "))
    switch cleaned.lowercased() {
    case "mx-cfdi-4.0-xml": return "SAT CFDI 4.0 XML"
    case "mx-cfdi-4.0-pagos-2.0-xml": return "SAT CFDI 4.0 Pagos 2.0 XML"
    case "mx-cfdi-cancelacion-acuse-xml": return "MX SAT Cancellation Acuse"
    case "mx-cfdi-cancelacion-xml": return "MX SAT Cancellation Request"
    case "xrechnung-3.0-ubl-2.1": return "XRechnung 3.0 (UBL 2.1)"
    case "peppol-bis-3.0-ubl-2.1": return "Peppol BIS 3.0 (UBL 2.1)"
    case "factur-x-en16931-cii-xml": return "FR Factur-X EN 16931 CII XML"
    case "fr-fec-txt": return "FR DGFiP FEC (18-Column)"
    case "it-fatturapa-1.2.2-xml", "it-fatturapa-v1.2.2-fpr12", "it-fatturapa-v1.2.2-fpa12": return "IT FatturaPA v1.2.2 (SDI)"
    case "br-nfe-4.00-proc-xml", "br-nfe-4.00-xml", "br-sefaz-nfe-4.00-proc-xml": return "Brazil SEFAZ NF-e 4.00 XML"
    case "in-gst-einvoice-1.1-irp-signed-json", "in-gst-einvoice-1.1-json", "in-gst-einvoice-v1.1-json", "in-nic-gst-einvoice-v1.1-irp-json":
        return "India NIC GST e-Invoice v1.1 JSON"
    case "us-sales-tax-json-v1": return "US Sales Tax Invoice JSON"
    case "ussalestaxreturnjson": return "US Sales Tax Return JSON"
    case "gobdgdpdupackage": return "DE GoBD / GDPdU Archive"
    default:
        guard !cleaned.contains(" "), cleaned.contains("-") || cleaned.contains("_") else {
            return cleaned
        }
        let tokenMap: [String: String] = [
            "xml": "XML",
            "json": "JSON",
            "pdf": "PDF",
            "csv": "CSV",
            "txt": "TXT",
            "ubl": "UBL",
            "cii": "CII",
            "gst": "GST",
            "vat": "VAT",
            "irp": "IRP",
            "nic": "NIC",
            "sat": "SAT",
            "cfdi": "CFDI",
            "sefaz": "SEFAZ",
            "sdi": "SDI",
            "fec": "FEC",
            "gobd": "GoBD",
            "gdpdu": "GDPdU",
            "nfe": "NF-e",
            "einvoice": "e-Invoice",
            "fatturapa": "FatturaPA",
            "xrechnung": "XRechnung",
            "peppol": "Peppol",
            "bis": "BIS",
            "edi": "EDI",
            "x12": "X12",
            "idoc": "IDoc",
            "us": "US",
            "de": "DE",
            "mx": "MX",
            "fr": "FR",
            "it": "IT",
            "br": "Brazil",
            "in": "India",
            "eu": "EU",
            "uk": "UK",
        ]
        return cleaned
            .split(whereSeparator: { $0 == "-" || $0 == "_" })
            .map { part in
                let token = String(part)
                let lower = token.lowercased()
                if let mapped = tokenMap[lower] { return mapped }
                if token.first?.isNumber == true { return token }
                if lower.hasPrefix("v"), token.dropFirst().first?.isNumber == true { return lower }
                return token.prefix(1).uppercased() + token.dropFirst().lowercased()
            }
            .joined(separator: " ")
    }
}

/// Cleans long printable PDF card titles so they never truncate beside the PDF standard pill,
/// while moving any embedded `(S/N ...)` token onto the monospace reference row below.
func formatPrintableDocumentDisplay(_ doc: ErpCopilotsReport.PrintableDocument) -> (title: String, referenceLine: String) {
    var serialDetail: String? = nil
    if let openParen = doc.title.range(of: "(S/N ", options: .caseInsensitive),
        let closeParen = doc.title[openParen.lowerBound...].firstIndex(of: ")")
    {
        let inner = doc.title[doc.title.index(after: openParen.lowerBound)..<closeParen]
            .trimmingCharacters(in: .whitespacesAndNewlines)
        if !inner.isEmpty {
            serialDetail = inner
        }
    }

    let referenceLine: String
    if let serialDetail, !doc.referenceId.localizedCaseInsensitiveContains(serialDetail) {
        referenceLine = "\(doc.referenceId) · \(serialDetail)"
    } else {
        referenceLine = doc.referenceId
    }

    let title: String
    switch doc.kind.lowercased() {
    case "po":
        title = "Purchase Order"
    case "packing-slip":
        title = "Shipment Packing Slip"
    case "commercial-invoice":
        title = "Customs Commercial Invoice"
    case "coc":
        title = "Certificate of Conformance (CoC)"
    case "hybrid-facturx":
        title = "Hybrid Factur-X Invoice"
    case "traveler":
        title = "Shop-Floor QR Traveler"
    default:
        var stripped = doc.title
        if let openParen = stripped.range(of: "(S/N ", options: .caseInsensitive),
            let closeParen = stripped[openParen.lowerBound...].firstIndex(of: ")")
        {
            stripped.removeSubrange(openParen.lowerBound...closeParen)
        }
        if !doc.referenceId.isEmpty {
            stripped = stripped.replacingOccurrences(of: doc.referenceId, with: "")
        }
        let cleaned = stripped
            .replacingOccurrences(of: "  ", with: " ")
            .trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: "-·:")))
        title = cleaned.isEmpty ? doc.title : cleaned
    }

    return (title, referenceLine)
}

/// Formats an exact decimal string with thousand separators without floating-point rounding.
func formatDecimalString(_ raw: String) -> String {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return raw }
    let negative = trimmed.hasPrefix("-")
    let body = negative ? String(trimmed.dropFirst()) : trimmed
    let parts = body.split(separator: ".", maxSplits: 1, omittingEmptySubsequences: false)
    let intPart = String(parts[0])
    guard intPart.allSatisfy(\.isNumber), intPart.count > 3 else { return trimmed }
    var grouped = ""
    let chars = Array(intPart)
    for (idx, ch) in chars.enumerated() {
        if idx > 0 && (chars.count - idx) % 3 == 0 {
            grouped.append(",")
        }
        grouped.append(ch)
    }
    let prefix = negative ? "-" : ""
    if parts.count == 2 {
        return "\(prefix)\(grouped).\(parts[1])"
    }
    return "\(prefix)\(grouped)"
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
            .lineLimit(1)
            .foregroundStyle(tint)
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(tint.opacity(0.14), in: .capsule)
    }
}

private struct FilterChipButton: View {
    @Environment(\.colorScheme) private var colorScheme
    let title: String
    let tint: Color
    let isSelected: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(.caption.weight(isSelected ? .semibold : .medium))
                .lineLimit(1)
                .foregroundStyle(isSelected ? (colorScheme == .dark ? Color.black : Color.white) : tint)
                .padding(.horizontal, 9)
                .padding(.vertical, 4)
                .background(
                    isSelected ? tint : tint.opacity(0.12),
                    in: .capsule
                )
                .overlay(
                    Capsule()
                        .strokeBorder(isSelected ? tint : tint.opacity(0.32), lineWidth: 1)
                )
        }
        .buttonStyle(.plain)
        .contentShape(Capsule())
    }
}

/// Compact wrapping horizontal layout for pill chips so items size naturally without grid gaps.
private struct FlowWrapLayout: Layout {
    var spacing: CGFloat = 6
    var lineSpacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let maxWidth = proposal.width ?? .infinity
        var currentX: CGFloat = 0
        var currentY: CGFloat = 0
        var lineHeight: CGFloat = 0
        var totalWidth: CGFloat = 0

        for view in subviews {
            let size = view.sizeThatFits(.unspecified)
            if currentX > 0 && currentX + size.width > maxWidth {
                currentX = 0
                currentY += lineHeight + lineSpacing
                lineHeight = 0
            }
            currentX += size.width + spacing
            lineHeight = max(lineHeight, size.height)
            totalWidth = max(totalWidth, currentX - spacing)
        }
        return CGSize(width: min(totalWidth, maxWidth), height: currentY + lineHeight)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var currentX = bounds.minX
        var currentY = bounds.minY
        var lineHeight: CGFloat = 0

        for view in subviews {
            let size = view.sizeThatFits(.unspecified)
            if currentX > bounds.minX && currentX + size.width > bounds.maxX {
                currentX = bounds.minX
                currentY += lineHeight + lineSpacing
                lineHeight = 0
            }
            view.place(
                at: CGPoint(x: currentX, y: currentY),
                proposal: ProposedViewSize(width: size.width, height: size.height)
            )
            currentX += size.width + spacing
            lineHeight = max(lineHeight, size.height)
        }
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
