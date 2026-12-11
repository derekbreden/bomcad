import AppKit
import Foundation
import PDFKit
import SwiftUI
import simd

// MARK: - Local Workspace Enums

private enum PartsSidebarFilter: String, CaseIterable, Identifiable {
    case all = "All"
    case plates = "Plates"
    case made = "Made"
    case offShelf = "Off Shelf"
    case assemblies = "Assemblies"

    var id: String { rawValue }
}

private enum PartsSidebarViewMode: String {
    case grid
    case tree
}

private enum CADSelectMode: String, CaseIterable, Identifiable {
    case off = "Off"
    case component = "Component"
    case edge = "Edge"

    var id: String { rawValue }
}

private enum FitMotionOption: String, CaseIterable, Identifiable {
    case `static` = "static"
    case sliding = "sliding"
    case press = "press"

    var id: String { rawValue }

    var label: String {
        switch self {
        case .static: return "Static 0.15 mm"
        case .sliding: return "Sliding 0.25 mm"
        case .press: return "Press -0.05 mm"
        }
    }

    var shortLabel: String {
        switch self {
        case .static: return "Static"
        case .sliding: return "Sliding"
        case .press: return "Press"
        }
    }

    static func fromCoreString(_ value: String) -> FitMotionOption {
        switch value.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "sliding", "slide", "moving":
            return .sliding
        case "press", "interference", "tight":
            return .press
        default:
            return .static
        }
    }
}

private enum InlineStockActionKind: String {
    case receipt
    case count
}

// MARK: - Main Parts / 3D / Print / Fit / Drawing Workspace

public struct PartsWorkspaceView: View {
    @Bindable public var store: AppStore

    // Sidebar state
    @State private var sidebarSearch: String = ""
    @State private var sidebarFilter: PartsSidebarFilter = .all
    @State private var sidebarViewMode: PartsSidebarViewMode = .grid
    @State private var expandedTreeKeys: Set<String> = []

    // Workspace chrome & sub-mode fallback (when no explicit tab is open)
    @State private var fallbackSubMode: PartSubMode = .view3D
    @State private var showInspector: Bool = true

    // 3D CAD Viewport state
    @State private var cadController = CADViewportController()
    @State private var loadedScene: SceneBuffersBox?
    @State private var loadedSceneKey: String = ""
    @State private var sceneRevision: Int = 0
    @State private var selectMode: CADSelectMode = .component
    @State private var blueprintXRay: Bool = false
    @State private var showRulers: Bool = false
    @State private var isOrthographic: Bool = false
    @State private var showSolidFinder: Bool = false
    @State private var solidFinderQuery: String = ""
    @State private var sectionEnabled: Bool = false
    @State private var showSectionCard: Bool = false
    @State private var sectionAxis: SectionAxis = .z
    @State private var sectionOffset: Float = 0
    @State private var sectionFlipped: Bool = false
    @State private var sectionComputeTask: Task<Void, Never>?
    @State private var activePick: PickRayResult?
    @State private var hiddenSolidIds: Set<String> = []
    @State private var isolatedSolidId: String?

    // Print Playback Viewport state
    @State private var printController = PrintViewportController()
    @State private var selectedPlateId: String = ""
    @State private var loadedPrint: PrintBuffersBox?
    @State private var loadedPrintKey: String = ""
    @State private var printRevision: Int = 0
    @State private var printIsPlaying: Bool = false
    @State private var printCurrentTime: Float = 0
    @State private var printCurrentLayer: UInt32 = 1
    @State private var printSpeed: Float = 24.0
    @State private var printCameraMode: PrintCameraMode = .print
    @State private var printColorMode: PrintColorMode = .type
    @State private var printSliceFocus: Bool = false
    @State private var printKindMask: PrintRoadKindMask = .all
    @State private var showPrintSettings: Bool = false

    // Fit Bench Viewport state
    @State private var fitController = CADViewportController()
    @State private var selectedFitId: String?
    @State private var fitHostSolid: String = ""
    @State private var fitMateSolid: String = ""
    @State private var fitMotion: FitMotionOption = .static
    @State private var fitIsApart: Bool = false
    @State private var fitApartOffset: Float = 0
    @State private var fitApartAnimTask: Task<Void, Never>?
    @State private var fitComputed: ComputedFitResult?

    // Drawing Viewer state
    @State private var selectedDrawingPath: String = ""
    @State private var pdfController = BomcadPDFController()

    // Inspector inline stock form
    @State private var activeStockAction: InlineStockActionKind?
    @State private var stockQuantityText: String = "1"
    @State private var stockNoteText: String = ""
    @State private var showCostElements: Bool = false

    private let printSpeedChoices: [Float] = [1, 4, 12, 24, 60, 120, 240, 480, 960]

    public init(store: AppStore) {
        self.store = store
    }

    // MARK: - Derived Active Context

    private var activeSubMode: PartSubMode {
        if let tab = store.activeTab {
            switch tab.kind {
            case .part3D, .printPlate, .fitPair:
                return tab.subMode
            default:
                return fallbackSubMode
            }
        }
        return fallbackSubMode
    }

    private var activeMaterialId: String? {
        if let selected = store.selectedMaterialId, !selected.isEmpty {
            return selected
        }
        if let tabMat = store.activeTab?.kind.materialId, !tabMat.isEmpty {
            return tabMat
        }
        if let fit = activePreauthoredFit, !fit.hostMaterial.isEmpty {
            return fit.hostMaterial
        }
        return store.partsResponse.roots.first ?? store.parts.first?.id
    }

    private var activeMaterial: MaterialItem? {
        guard let id = activeMaterialId else { return nil }
        return store.material(id: id)
    }

    private var activeModelKey: String {
        if let tab = store.activeTab {
            switch tab.kind {
            case .part3D(_, let modelKey) where !modelKey.isEmpty:
                return modelKey
            case .fitPair(let fitId, let modelKey, _, _):
                if !modelKey.isEmpty { return modelKey }
                if let fitId, let fit = store.fits.first(where: { $0.id == fitId }),
                   let mk = fit.modelKey, !mk.isEmpty {
                    return mk
                }
            default:
                break
            }
        }
        if activeSubMode == .fit, let fit = activePreauthoredFit,
           let mk = fit.modelKey, !mk.isEmpty {
            return mk
        }
        if let mat = activeMaterial, let key = mat.primaryModelKey, !key.isEmpty {
            return key
        }
        return store.defaultModelKey ?? ""
    }

    private var activeDrawings: [GuideDocument] {
        guard let matId = activeMaterialId else { return [] }
        return store.guides(forMaterial: matId).filter {
            $0.isDrawing || $0.path.lowercased().hasSuffix(".pdf")
        }
    }

    private var hasDrawingForActiveMaterial: Bool {
        !activeDrawings.isEmpty
    }

    private var directPlatesForActiveMaterial: [PlateSummary] {
        guard let matId = activeMaterialId else { return [] }
        return store.plates(forMaterial: matId)
    }

    private var activePlateId: String {
        if let tab = store.activeTab, case .printPlate(let plateId, _) = tab.kind, !plateId.isEmpty {
            if !selectedPlateId.isEmpty && store.plate(id: selectedPlateId) != nil {
                return selectedPlateId
            }
            return plateId
        }
        if !selectedPlateId.isEmpty && store.plate(id: selectedPlateId) != nil {
            return selectedPlateId
        }
        if let direct = directPlatesForActiveMaterial.first {
            return direct.id
        }
        return store.plates.first?.id ?? ""
    }

    private var activePlate: PlateSummary? {
        store.plate(id: activePlateId)
    }

    private var activePreauthoredFit: FitItem? {
        if let selectedFitId, let found = store.fits.first(where: { $0.id == selectedFitId }) {
            return found
        }
        if let tab = store.activeTab, case .fitPair(let fitId, _, _, _) = tab.kind,
           let fitId, let found = store.fits.first(where: { $0.id == fitId }) {
            return found
        }
        return nil
    }

    private var workspaceTitle: String {
        switch activeSubMode {
        case .print:
            if let plate = activePlate { return plate.label }
        case .fit:
            if let fit = activePreauthoredFit { return fit.title }
            if !fitHostSolid.isEmpty && !fitMateSolid.isEmpty {
                return "\(fitHostSolid) / \(fitMateSolid)"
            }
        case .drawing:
            if let doc = resolvedActiveDrawing { return doc.title }
        case .view3D:
            break
        }
        if let tab = store.activeTab {
            return tab.title
        }
        if let mat = activeMaterial {
            return mat.displayName
        }
        return store.overview.name
    }

    private var workspaceSubtitle: String {
        switch activeSubMode {
        case .view3D:
            let meshes = cadController.loadedMeshCount
            let tris = cadController.loadedTriangleCount
            if meshes > 0 {
                return "\(meshes) \(meshes == 1 ? "solid" : "solids") · \(formatTriangleCount(tris))"
            }
            return activeModelKey.isEmpty ? "3D CAD Stage" : activeModelKey
        case .print:
            if let plate = activePlate {
                var bits: [String] = []
                if plate.layers > 0 { bits.append("\(plate.layers) layers") }
                if plate.estimatedSeconds > 0 { bits.append(formatDuration(plate.estimatedSeconds)) }
                if !plate.filament.isEmpty { bits.append(plate.filament) }
                return bits.isEmpty ? plate.scope : bits.joined(separator: " · ")
            }
            return "Print Playback"
        case .fit:
            if let fit = activePreauthoredFit {
                return "\(fit.hostName) vs \(fit.mateName) · \(fitMotion.label)"
            }
            return "Two-part clearance bench · \(fitMotion.label)"
        case .drawing:
            if let doc = resolvedActiveDrawing {
                return doc.pages > 0 ? "\(doc.pages) \(doc.pages == 1 ? "page" : "pages") · \((doc.path as NSString).lastPathComponent)" : (doc.path as NSString).lastPathComponent
            }
            return "Engineering Drawing"
        }
    }

    private var resolvedActiveDrawing: GuideDocument? {
        if !selectedDrawingPath.isEmpty,
           let match = activeDrawings.first(where: { $0.path == selectedDrawingPath }) {
            return match
        }
        return activeDrawings.first
    }

    // MARK: - Body

    public var body: some View {
        HStack(spacing: 0) {
            leftPartsSidebar
            centerWorkspaceColumn
            if showInspector {
                rightMaterialInspector
                    .transition(.move(edge: .trailing))
            }
        }
        .background(BomcadTheme.windowBg)
        .onAppear {
            syncContextFromActiveTab()
            ensureInitialSceneAndPrintLoaded()
            registerCaptureHandler()
        }
        .onChange(of: store.activeTabId) { _, _ in
            syncContextFromActiveTab()
            ensureInitialSceneAndPrintLoaded()
        }
        .onChange(of: activeSubMode) { _, newMode in
            ensureInitialSceneAndPrintLoaded()
            if newMode == .fit {
                initializeFitSelectionIfNeeded()
            }
            if newMode == .drawing, let first = activeDrawings.first {
                selectedDrawingPath = first.path
            }
        }
        .onChange(of: activeModelKey) { _, _ in
            loadActiveSceneIfNeeded(force: false)
        }
        .onChange(of: activePlateId) { _, _ in
            if activeSubMode == .print {
                loadActivePrintIfNeeded(force: false)
            }
        }
        .onChange(of: store.liveReloadGeneration) { _, _ in
            loadActiveSceneIfNeeded(force: true)
            if activeSubMode == .print {
                loadActivePrintIfNeeded(force: true)
            }
        }
        .onChange(of: store.pendingPrintLayer) { _, pending in
            guard let pending, activeSubMode == .print else { return }
            printIsPlaying = false
            printCurrentLayer = UInt32(max(1, pending))
            store.pendingPrintLayer = nil
        }
        .onChange(of: store.selectedSolidName) { _, newSolid in
            guard let newSolid, !newSolid.isEmpty, activeSubMode == .view3D else { return }
            cadController.frameSolid(id: newSolid, animated: true)
        }
    }

    // MARK: - 1. Left Parts Sidebar (256px, #1a2126)

    private var leftPartsSidebar: some View {
        VStack(spacing: 0) {
            // Header
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 1) {
                    Text(store.overview.name.isEmpty ? "Parts" : store.overview.name)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .lineLimit(1)

                    Text(sidebarCountSummary)
                        .font(BomcadTheme.mono(10.5, weight: .regular))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textTertiary)
                }

                Spacer(minLength: 4)

                // Grid vs BOM Tree Switch
                HStack(spacing: 2) {
                    sidebarModeButton(icon: "square.grid.2x2", mode: .grid, help: "2-column Thumbnail Grid")
                    sidebarModeButton(icon: "list.bullet.indent", mode: .tree, help: "BOM Tree")
                }
                .padding(2)
                .background(BomcadTheme.tabBarWell, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
            }
            .padding(.horizontal, 12)
            .padding(.top, 11)
            .padding(.bottom, 8)

            // Search input
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11))
                    .foregroundStyle(BomcadTheme.textTertiary)

                TextField("Filter parts, IDs, plates…", text: $sidebarSearch)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12))
                    .foregroundStyle(BomcadTheme.textPrimary)

                if !sidebarSearch.isEmpty {
                    Button {
                        sidebarSearch = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(BomcadTheme.textTertiary)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .background(BomcadTheme.tabBarWell, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
            )
            .padding(.horizontal, 12)
            .padding(.bottom, 8)

            // Scope / Acquisition Filter Chips
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 4) {
                    ForEach(PartsSidebarFilter.allCases) { filter in
                        let selected = (sidebarFilter == filter)
                        Button {
                            sidebarFilter = filter
                        } label: {
                            Text(filter.rawValue)
                                .font(.system(size: 10.5, weight: selected ? .semibold : .medium))
                                .foregroundStyle(selected ? BomcadTheme.accentInk : BomcadTheme.textSecondary)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 4)
                                .background(
                                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                                        .fill(selected ? BomcadTheme.accent : Color.white.opacity(0.04))
                                )
                                .overlay(
                                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                                        .strokeBorder(selected ? Color.clear : BomcadTheme.hairline, lineWidth: 1)
                                )
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 12)
            }
            .padding(.bottom, 8)

            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(height: 1)

            // Main Sidebar List / Grid
            ScrollView {
                if sidebarFilter == .plates {
                    platesSidebarContent
                } else if sidebarViewMode == .grid {
                    partsGridSidebarContent
                } else {
                    bomTreeSidebarContent
                }
            }
        }
        .frame(width: 256)
        .background(BomcadTheme.sidebarBg)
        .overlay(alignment: .trailing) {
            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(width: 1)
        }
    }

    private func sidebarModeButton(icon: String, mode: PartsSidebarViewMode, help: String) -> some View {
        let active = (sidebarViewMode == mode)
        return Button {
            sidebarViewMode = mode
        } label: {
            Image(systemName: icon)
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(active ? BomcadTheme.textPrimary : BomcadTheme.textTertiary)
                .frame(width: 24, height: 22)
                .background(
                    active ? BomcadTheme.cardBg : Color.clear,
                    in: RoundedRectangle(cornerRadius: 5, style: .continuous)
                )
        }
        .buttonStyle(.plain)
        .help(help)
    }

    private var sidebarCountSummary: String {
        if sidebarFilter == .plates {
            let count = filteredPlates.count
            return "\(count) \(count == 1 ? "plate" : "plates")"
        }
        let filtered = filteredMaterials.count
        let total = store.parts.count
        return filtered == total ? "\(total) parts" : "\(filtered) / \(total) parts"
    }

    private var filteredPlates: [PlateSummary] {
        let q = sidebarSearch.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return store.plates }
        return store.plates.filter { plate in
            plate.label.lowercased().contains(q)
                || plate.id.lowercased().contains(q)
                || plate.material.lowercased().contains(q)
                || plate.filament.lowercased().contains(q)
                || plate.scope.lowercased().contains(q)
        }
    }

    private var filteredAssemblies: [AssemblyEntry] {
        let q = sidebarSearch.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let flattened = flattenAssemblies(store.partsResponse.assemblies)
        guard !q.isEmpty else { return flattened }
        return flattened.filter { asm in
            asm.label.lowercased().contains(q)
                || asm.id.lowercased().contains(q)
                || (asm.materialId?.lowercased().contains(q) ?? false)
        }
    }

    private var filteredMaterials: [MaterialItem] {
        let q = sidebarSearch.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return store.parts.filter { mat in
            let matchesScope: Bool
            switch sidebarFilter {
            case .all:
                matchesScope = true
            case .plates:
                matchesScope = mat.acquisitionGroup == "print_plate" || mat.hasPrint
            case .made:
                matchesScope = mat.acquisitionGroup == "made_to_order"
            case .offShelf:
                matchesScope = mat.acquisitionGroup == "off_the_shelf"
            case .assemblies:
                matchesScope = mat.acquisitionGroup == "assembly" || mat.kind.lowercased() == "assembly" || !mat.bomItems.isEmpty
            }
            guard matchesScope else { return false }
            guard !q.isEmpty else { return true }
            return mat.id.lowercased().contains(q)
                || mat.displayName.lowercased().contains(q)
                || mat.description.lowercased().contains(q)
                || (mat.manufacturerNumber?.lowercased().contains(q) ?? false)
                || (mat.provider?.lowercased().contains(q) ?? false)
                || mat.aliases.contains(where: { $0.lowercased().contains(q) })
        }
    }

    private func flattenAssemblies(_ items: [AssemblyEntry]) -> [AssemblyEntry] {
        var out: [AssemblyEntry] = []
        for item in items {
            out.append(item)
            if !item.children.isEmpty {
                out.append(contentsOf: flattenAssemblies(item.children))
            }
        }
        return out
    }

    // MARK: Sidebar — Plates Mode

    private var platesSidebarContent: some View {
        VStack(alignment: .leading, spacing: 10) {
            if filteredPlates.isEmpty {
                emptySidebarPlaceholder(icon: "printer", text: "No print plates match")
            } else if sidebarViewMode == .grid {
                LazyVGrid(columns: [GridItem(.flexible(), spacing: 8), GridItem(.flexible(), spacing: 8)], spacing: 10) {
                    ForEach(filteredPlates) { plate in
                        let isSelected = (activeSubMode == .print && activePlateId == plate.id)
                        PartThumbnailCard(
                            title: plate.label,
                            code: plate.filament.isEmpty ? plate.material : plate.filament,
                            thumbnailPath: plate.thumbnailPath,
                            rootPath: store.overview.rootPath,
                            fallbackSymbol: "printer",
                            isSelected: isSelected,
                            statusColor: nil,
                            hasPrint: true,
                            hasDrawing: false,
                            hasFit: false,
                            footerMeta: plate.layers > 0 ? "\(plate.layers)L · \(formatDuration(plate.estimatedSeconds))" : nil
                        ) {
                            selectedPlateId = plate.id
                            if !plate.material.isEmpty {
                                store.selectedMaterialId = plate.material
                            }
                            store.openPrintTab(plateId: plate.id, materialId: plate.material)
                        }
                    }
                }
                .padding(10)
            } else {
                LazyVStack(spacing: 2) {
                    ForEach(filteredPlates) { plate in
                        let isSelected = (activeSubMode == .print && activePlateId == plate.id)
                        Button {
                            selectedPlateId = plate.id
                            if !plate.material.isEmpty {
                                store.selectedMaterialId = plate.material
                            }
                            store.openPrintTab(plateId: plate.id, materialId: plate.material)
                        } label: {
                            HStack(spacing: 8) {
                                Image(systemName: "printer")
                                    .font(.system(size: 11))
                                    .foregroundStyle(isSelected ? BomcadTheme.accent : BomcadTheme.textTertiary)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(plate.label)
                                        .font(.system(size: 12, weight: isSelected ? .semibold : .medium))
                                        .foregroundStyle(BomcadTheme.textPrimary)
                                        .lineLimit(1)
                                    HStack(spacing: 5) {
                                        if !plate.filament.isEmpty {
                                            Text(plate.filament)
                                                .font(BomcadTheme.mono(10, weight: .regular))
                                                .foregroundStyle(BomcadTheme.textSecondary)
                                        }
                                        if plate.layers > 0 {
                                            Text("\(plate.layers)L · \(formatDuration(plate.estimatedSeconds))")
                                                .font(BomcadTheme.mono(10, weight: .regular))
                                                .monospacedDigit()
                                                .foregroundStyle(BomcadTheme.textTertiary)
                                        }
                                    }
                                }
                                Spacer(minLength: 0)
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 7)
                            .background(
                                RoundedRectangle(cornerRadius: 7, style: .continuous)
                                    .fill(isSelected ? BomcadTheme.accent.opacity(0.16) : Color.clear)
                            )
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(8)
            }
        }
    }

    // MARK: Sidebar — 2-Column Thumbnail Grid

    private var partsGridSidebarContent: some View {
        VStack(alignment: .leading, spacing: 12) {
            if (sidebarFilter == .all || sidebarFilter == .assemblies) && !filteredAssemblies.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    Text("ASSEMBLIES")
                        .font(BomcadTheme.mono(9.5, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)
                        .padding(.horizontal, 12)
                        .padding(.top, 10)

                    LazyVGrid(columns: [GridItem(.flexible(), spacing: 8), GridItem(.flexible(), spacing: 8)], spacing: 10) {
                        ForEach(filteredAssemblies) { asm in
                            let isSelected = (activeSubMode != .print)
                                && ((asm.materialId != nil && asm.materialId == activeMaterialId)
                                    || (!asm.modelKey.isEmpty && asm.modelKey == activeModelKey && activeMaterialId == asm.materialId))
                            PartThumbnailCard(
                                title: asm.label,
                                code: asm.materialId ?? asm.id,
                                thumbnailPath: asm.thumbnailPath,
                                rootPath: store.overview.rootPath,
                                fallbackSymbol: "cube.transparent",
                                isSelected: isSelected,
                                statusColor: nil,
                                hasPrint: false,
                                hasDrawing: false,
                                hasFit: false
                            ) {
                                if let matId = asm.materialId {
                                    store.selectedMaterialId = matId
                                }
                                store.openPartTab(
                                    materialId: asm.materialId ?? "",
                                    modelKey: asm.modelKey,
                                    subMode: .view3D
                                )
                            }
                        }
                    }
                    .padding(.horizontal, 10)
                }
            }

            if filteredMaterials.isEmpty && filteredAssemblies.isEmpty {
                emptySidebarPlaceholder(icon: "shippingbox", text: "No parts match \"\(sidebarSearch)\"")
            } else if !filteredMaterials.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    if (sidebarFilter == .all || sidebarFilter == .assemblies) && !filteredAssemblies.isEmpty {
                        Text("MATERIALS")
                            .font(BomcadTheme.mono(9.5, weight: .semibold))
                            .foregroundStyle(BomcadTheme.textTertiary)
                            .padding(.horizontal, 12)
                            .padding(.top, 4)
                    }

                    LazyVGrid(columns: [GridItem(.flexible(), spacing: 8), GridItem(.flexible(), spacing: 8)], spacing: 10) {
                        ForEach(filteredMaterials) { mat in
                            let isSelected = (activeMaterialId == mat.id && activeSubMode != .print)
                            PartThumbnailCard(
                                title: mat.displayName,
                                code: mat.id,
                                thumbnailPath: mat.thumbnailPath,
                                rootPath: store.overview.rootPath,
                                fallbackSymbol: materialSymbol(for: mat),
                                isSelected: isSelected,
                                statusColor: mat.stock.map { BomcadTheme.statusColor(for: $0.status) },
                                hasPrint: mat.hasPrint,
                                hasDrawing: mat.hasDrawing,
                                hasFit: mat.hasFit
                            ) {
                                selectMaterial(mat)
                            }
                        }
                    }
                    .padding(.horizontal, 10)
                    .padding(.top, filteredAssemblies.isEmpty ? 10 : 0)
                    .padding(.bottom, 14)
                }
            }
        }
    }

    // MARK: Sidebar — BOM Tree Mode

    private struct BOMTreeRow: Identifiable {
        let id: String
        let material: MaterialItem
        let depth: Int
        let quantity: Double?
        let hasChildren: Bool
    }

    private var flattenedTreeRows: [BOMTreeRow] {
        let byId = Dictionary(uniqueKeysWithValues: store.parts.map { ($0.id, $0) })

        // Flat list when actively searching or narrowed to a specific acquisition filter
        if !sidebarSearch.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || sidebarFilter != .all {
            return filteredMaterials.map { mat in
                BOMTreeRow(id: mat.id, material: mat, depth: 0, quantity: nil, hasChildren: false)
            }
        }

        let rootIds: [String]
        if !store.partsResponse.roots.isEmpty {
            rootIds = store.partsResponse.roots
        } else {
            let referenced = Set(store.parts.flatMap { $0.bomItems.map(\.material) })
            let topLevel = store.parts.filter { !referenced.contains($0.id) }.map(\.id)
            rootIds = topLevel.isEmpty ? store.parts.map(\.id) : topLevel
        }

        var rows: [BOMTreeRow] = []
        var emittedIds = Set<String>()

        func walk(materialId: String, depth: Int, qty: Double?, pathKey: String, ancestors: Set<String>) {
            guard let mat = byId[materialId] else { return }
            let rowKey = "\(pathKey)/\(materialId)"
            let validChildren = mat.bomItems.filter { byId[$0.material] != nil && !ancestors.contains($0.material) }
            let hasChildren = !validChildren.isEmpty

            rows.append(
                BOMTreeRow(
                    id: rowKey,
                    material: mat,
                    depth: depth,
                    quantity: qty,
                    hasChildren: hasChildren
                )
            )
            emittedIds.insert(materialId)

            let isExpanded = expandedTreeKeys.contains(rowKey) || depth == 0
            guard hasChildren && isExpanded else { return }

            var nextAncestors = ancestors
            nextAncestors.insert(materialId)
            for (idx, child) in validChildren.enumerated() {
                walk(
                    materialId: child.material,
                    depth: depth + 1,
                    qty: child.quantity,
                    pathKey: "\(rowKey)#\(idx)",
                    ancestors: nextAncestors
                )
            }
        }

        for (idx, rid) in rootIds.enumerated() {
            walk(materialId: rid, depth: 0, qty: nil, pathKey: "root\(idx)", ancestors: [])
        }

        // Include any orphan/unreferenced catalog items at root depth so nothing is hidden
        for mat in store.parts where !emittedIds.contains(mat.id) {
            rows.append(BOMTreeRow(id: "extra/\(mat.id)", material: mat, depth: 0, quantity: nil, hasChildren: false))
        }

        return rows
    }

    private var bomTreeSidebarContent: some View {
        LazyVStack(spacing: 2) {
            if flattenedTreeRows.isEmpty {
                emptySidebarPlaceholder(icon: "list.bullet.indent", text: "No BOM items match")
            } else {
                ForEach(flattenedTreeRows) { row in
                    let isSelected = (activeMaterialId == row.material.id)
                    let isExpanded = expandedTreeKeys.contains(row.id) || row.depth == 0

                    HStack(spacing: 5) {
                        if row.depth > 0 {
                            Color.clear
                                .frame(width: CGFloat(min(row.depth, 5)) * 12)
                                .overlay(alignment: .trailing) {
                                    Rectangle()
                                        .fill(BomcadTheme.hairline)
                                        .frame(width: 1)
                                        .padding(.trailing, 4)
                                }
                        }

                        if row.hasChildren {
                            Button {
                                if expandedTreeKeys.contains(row.id) {
                                    expandedTreeKeys.remove(row.id)
                                } else {
                                    expandedTreeKeys.insert(row.id)
                                }
                            } label: {
                                Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                                    .font(.system(size: 9, weight: .semibold))
                                    .foregroundStyle(BomcadTheme.textTertiary)
                                    .frame(width: 14, height: 14)
                            }
                            .buttonStyle(.plain)
                        } else {
                            Color.clear.frame(width: 14, height: 14)
                        }

                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 4) {
                                Text(row.material.id)
                                    .font(BomcadTheme.mono(10, weight: .semibold))
                                    .monospacedDigit()
                                    .foregroundStyle(isSelected ? BomcadTheme.accent : BomcadTheme.textSecondary)

                                Text(shortAcquisitionTag(row.material.acquisitionGroup))
                                    .font(BomcadTheme.mono(8.5, weight: .semibold))
                                    .foregroundStyle(BomcadTheme.textTertiary)
                                    .padding(.horizontal, 4)
                                    .padding(.vertical, 1)
                                    .background(Color.white.opacity(0.05), in: RoundedRectangle(cornerRadius: 3, style: .continuous))

                                Spacer(minLength: 2)

                                if let qty = row.quantity {
                                    Text("×\(formatCompactQty(qty))")
                                        .font(BomcadTheme.mono(10, weight: .medium))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textTertiary)
                                }
                            }

                            Text(row.material.displayName)
                                .font(.system(size: 11.5, weight: isSelected ? .semibold : .regular))
                                .foregroundStyle(BomcadTheme.textPrimary)
                                .lineLimit(1)
                        }
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 6)
                    .background(
                        RoundedRectangle(cornerRadius: 7, style: .continuous)
                            .fill(isSelected ? BomcadTheme.accent.opacity(0.16) : Color.clear)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 7, style: .continuous)
                            .strokeBorder(isSelected ? BomcadTheme.accent.opacity(0.45) : Color.clear, lineWidth: 1)
                    )
                    .contentShape(Rectangle())
                    .onTapGesture {
                        selectMaterial(row.material)
                    }
                }
            }
        }
        .padding(8)
    }

    private func emptySidebarPlaceholder(icon: String, text: String) -> some View {
        VStack(spacing: 8) {
            Image(systemName: icon)
                .font(.system(size: 22, weight: .light))
                .foregroundStyle(BomcadTheme.textTertiary)
            Text(text)
                .font(.system(size: 12))
                .foregroundStyle(BomcadTheme.textTertiary)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 36)
        .padding(.horizontal, 16)
    }

    private func selectMaterial(_ mat: MaterialItem) {
        store.selectedMaterialId = mat.id
        activeStockAction = nil

        if mat.acquisitionGroup == "print_plate",
           let plate = store.plates(forMaterial: mat.id).first,
           mat.primaryModelKey == nil {
            selectedPlateId = plate.id
            store.openPrintTab(plateId: plate.id, materialId: mat.id)
        } else {
            store.openPartTab(
                materialId: mat.id,
                modelKey: mat.primaryModelKey,
                subMode: .view3D
            )
        }
    }

    // MARK: - 2. Center Workspace Column (Header + 3D / Print / Fit / Drawing Stage)

    private var centerWorkspaceColumn: some View {
        VStack(spacing: 0) {
            workspaceHeaderBar
            Group {
                switch activeSubMode {
                case .view3D:
                    cad3DStageView
                case .print:
                    printPlaybackStageView
                case .fit:
                    fitBenchStageView
                case .drawing:
                    drawingPDFStageView
                }
            }
            .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
        .clipped()
        .layoutPriority(1)
    }

    // MARK: Workspace Header (50px, #171d21)

    private var workspaceHeaderBar: some View {
        HStack(spacing: 12) {
            // Left: Title + Material ID badge + Subtitle
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 7) {
                    Text(workspaceTitle)
                        .font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    if let matId = activeMaterialId, !matId.isEmpty {
                        MonospaceBadge(matId, tint: BomcadTheme.textSecondary, fontSize: 10.5)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                }

                Text(workspaceSubtitle)
                    .font(.system(size: 11.5, weight: .regular))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textSecondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            .frame(minWidth: 120, alignment: .leading)

            Spacer(minLength: 8)

            // Center/Right: Segmented Mode Switch (3D | Print | Fit [| Drawing])
            modeSegmentedSwitch
                .fixedSize(horizontal: true, vertical: false)
                .layoutPriority(2)

            // Far Right: Save Picture + Inspector Toggle
            HStack(spacing: 6) {
                Button {
                    saveActivePicture()
                } label: {
                    Label("Save Picture", systemImage: "camera.fill")
                        .lineLimit(1)
                }
                .buttonStyle(GlassChipButtonStyle(compact: true))
                .fixedSize(horizontal: true, vertical: false)
                .help("Save a retina PNG snapshot of the current viewport (⌘⇧E)")
                .accessibilityIdentifier("workspace.savePicture")

                Button {
                    withAnimation(.easeOut(duration: 0.16)) {
                        showInspector.toggle()
                    }
                } label: {
                    Image(systemName: "sidebar.right")
                        .font(.system(size: 13, weight: .medium))
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: showInspector, compact: true))
                .fixedSize(horizontal: true, vertical: false)
                .help(showInspector ? "Hide Material Inspector" : "Show Material Inspector")
                .accessibilityIdentifier("workspace.toggleInspector")
            }
            .fixedSize(horizontal: true, vertical: false)
            .layoutPriority(2)
        }
        .padding(.horizontal, 14)
        .frame(height: 50)
        .background(BomcadTheme.windowBg)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(height: 1)
        }
    }

    private var modeSegmentedSwitch: some View {
        let modes: [PartSubMode] = hasDrawingForActiveMaterial || activeSubMode == .drawing
            ? [.view3D, .print, .fit, .drawing]
            : [.view3D, .print, .fit]
        let hasDirectPlate = !directPlatesForActiveMaterial.isEmpty

        return HStack(spacing: 2) {
            ForEach(modes) { mode in
                let isSelected = (activeSubMode == mode)
                let isMutedPrint = (mode == .print && !hasDirectPlate && !isSelected)

                Button {
                    setSubMode(mode)
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: mode.systemImage)
                            .font(.system(size: 11, weight: isSelected ? .semibold : .medium))
                            .foregroundStyle(
                                isSelected
                                    ? BomcadTheme.accent
                                    : (isMutedPrint ? BomcadTheme.textTertiary : BomcadTheme.textSecondary)
                            )

                        Text(mode.title)
                            .font(.system(size: 12, weight: isSelected ? .semibold : .medium))
                            .foregroundStyle(
                                isSelected
                                    ? BomcadTheme.textPrimary
                                    : (isMutedPrint ? BomcadTheme.textTertiary : BomcadTheme.textSecondary)
                            )
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(
                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                            .fill(isSelected ? BomcadTheme.cardHoverBg : Color.clear)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                            .strokeBorder(isSelected ? BomcadTheme.hairlineStrong : Color.clear, lineWidth: 1)
                    )
                    .opacity(isMutedPrint ? 0.72 : 1.0)
                }
                .buttonStyle(.plain)
                .help(modeTooltip(for: mode, hasDirectPlate: hasDirectPlate))
                .accessibilityIdentifier("mode.\(mode.rawValue)")
            }
        }
        .padding(3)
        .background(BomcadTheme.tabBarWell, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 9, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func modeTooltip(for mode: PartSubMode, hasDirectPlate: Bool) -> String {
        switch mode {
        case .view3D: return "Interactive 3D CAD assembly stage"
        case .print: return hasDirectPlate ? "3D print toolpath playback for this part" : "Inspect project print plates (none linked directly to this item)"
        case .fit: return "Two-part interactive clearance & fit bench"
        case .drawing: return "Engineering drawing PDF reader"
        }
    }

    private func setSubMode(_ mode: PartSubMode) {
        fallbackSubMode = mode
        if let tabId = store.activeTabId {
            store.updateTabSubMode(id: tabId, subMode: mode)
        }
        if mode == .print {
            if selectedPlateId.isEmpty, let direct = directPlatesForActiveMaterial.first ?? store.plates.first {
                selectedPlateId = direct.id
            }
            loadActivePrintIfNeeded(force: false)
        } else if mode == .fit {
            initializeFitSelectionIfNeeded()
        } else if mode == .drawing {
            if selectedDrawingPath.isEmpty, let doc = activeDrawings.first {
                selectedDrawingPath = doc.path
            }
        } else if mode == .view3D {
            loadActiveSceneIfNeeded(force: false)
        }
    }

    // MARK: - Mode 1: 3D CAD Stage (`CADMetalView` + Frosted Glass HUD)

    private var cad3DStageView: some View {
        ZStack {
            BomcadTheme.stageGradient

            CADMetalView(
                sceneBuffers: loadedScene?.pointer,
                sceneRevision: sceneRevision,
                controller: cadController,
                blueprintXRay: blueprintXRay,
                showRulers: showRulers,
                showEdges: true,
                sectionEnabled: sectionEnabled,
                sectionAxis: sectionAxis,
                sectionOffset: sectionOffset,
                sectionFlipped: sectionFlipped,
                selectedSolidId: activePick?.solid ?? store.selectedSolidName,
                hoveredSolidId: nil,
                hiddenSolidIds: hiddenSolidIds,
                isolatedSolidId: isolatedSolidId,
                fitMode: false,
                isOrthographic: isOrthographic,
                onPickRay: { origin, dir in
                    guard selectMode != .off, !activeModelKey.isEmpty else { return }
                    let hit = store.pickRay(modelKey: activeModelKey, origin: origin, dir: dir)
                    activePick = hit
                    if hit == nil {
                        store.selectedSolidName = nil
                    }
                },
                onHoverRay: nil
            )

            if loadedScene == nil {
                VStack(spacing: 10) {
                    Image(systemName: "cube.transparent")
                        .font(.system(size: 32, weight: .light))
                        .foregroundStyle(BomcadTheme.textPrimary.opacity(0.65))
                    Text(activeModelKey.isEmpty ? "Select a part or assembly to view in 3D" : "No 3D mesh available for \(activeModelKey)")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(BomcadTheme.textPrimary.opacity(0.85))
                }
                .frostedHUD(cornerRadius: 12, paddingHorizontal: 18, paddingVertical: 14)
            }

            // Floating HUD Overlay Layer
            VStack(spacing: 0) {
                // Top Row: Top-Left Pick Readout Card + Top-Right ViewCube & Solid Finder Popover
                HStack(alignment: .top, spacing: 12) {
                    if let pick = activePick {
                        pickReadoutCard(pick)
                            .transition(.opacity.combined(with: .move(edge: .top)))
                    }

                    Spacer(minLength: 12)

                    VStack(alignment: .trailing, spacing: 8) {
                        ViewCubeView(camera: cadController.camera, size: 78)

                        if showSolidFinder {
                            solidFinderPopover
                                .transition(.opacity.combined(with: .scale(scale: 0.96, anchor: .topTrailing)))
                        }
                    }
                }
                .padding(.top, 12)
                .padding(.horizontal, 12)

                Spacer(minLength: 8)

                // Bottom Row: Bottom-Left Vertical Glass Tool Rail (+ Section Card) + Bottom-Right View Chips
                HStack(alignment: .bottom, spacing: 10) {
                    bottomLeftCADToolRail

                    if showSectionCard {
                        sectionPlaneControlCard
                            .transition(.opacity.combined(with: .move(edge: .leading)))
                    }

                    Spacer(minLength: 12)

                    // Bottom-Right Reset + Ortho/Persp
                    HStack(spacing: 6) {
                        Button {
                            cadController.frameAll(preset: .iso, animated: true)
                        } label: {
                            Label("Reset view", systemImage: "arrow.counterclockwise")
                        }
                        .buttonStyle(GlassChipButtonStyle(compact: true))
                        .frostedHUD(cornerRadius: 9, paddingHorizontal: 4, paddingVertical: 4)

                        Button {
                            isOrthographic.toggle()
                        } label: {
                            HStack(spacing: 4) {
                                Image(systemName: isOrthographic ? "square.3.layers.3d" : "perspective")
                                    .font(.system(size: 11))
                                Text(isOrthographic ? "Ortho" : "Persp")
                            }
                        }
                        .buttonStyle(GlassChipButtonStyle(isSelected: isOrthographic, compact: true))
                        .frostedHUD(cornerRadius: 9, paddingHorizontal: 4, paddingVertical: 4)
                    }
                }
                .padding(.bottom, 12)
                .padding(.horizontal, 12)
            }
        }
        .animation(.easeOut(duration: 0.16), value: showSolidFinder)
        .animation(.easeOut(duration: 0.16), value: showSectionCard)
        .animation(.easeOut(duration: 0.15), value: activePick?.solid)
    }

    // MARK: 3D HUD — Bottom-Left Vertical Glass Tool Rail

    private var bottomLeftCADToolRail: some View {
        VStack(alignment: .leading, spacing: 7) {
            // Row 1: Find + Section
            HStack(spacing: 5) {
                Button {
                    showSolidFinder.toggle()
                } label: {
                    Label("Find", systemImage: "magnifyingglass")
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: showSolidFinder, compact: true))

                Button {
                    if showSectionCard {
                        showSectionCard = false
                        sectionEnabled = false
                    } else {
                        showSectionCard = true
                        sectionEnabled = true
                        initializeSectionOffsetToCenter()
                        scheduleSectionContourCompute()
                    }
                } label: {
                    Label("Section", systemImage: "square.split.2x1")
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: sectionEnabled, compact: true))
            }

            // Row 2: SELECT (Off | Component | Edge)
            VStack(alignment: .leading, spacing: 3.5) {
                Text("SELECT")
                    .font(BomcadTheme.mono(9, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(.leading, 2)

                HStack(spacing: 2) {
                    ForEach(CADSelectMode.allCases) { mode in
                        let selected = (selectMode == mode)
                        Button {
                            selectMode = mode
                            if mode == .off {
                                activePick = nil
                            }
                        } label: {
                            Text(mode.rawValue)
                                .font(.system(size: 11, weight: selected ? .semibold : .medium))
                                .foregroundStyle(selected ? BomcadTheme.accentInk : BomcadTheme.textSecondary)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 4)
                                .background(
                                    RoundedRectangle(cornerRadius: 5.5, style: .continuous)
                                        .fill(selected ? BomcadTheme.accent : Color.clear)
                                )
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(2)
                .background(Color.black.opacity(0.28), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
            }

            // Row 3: SHOW (Blueprint | Rulers | Show all)
            VStack(alignment: .leading, spacing: 3.5) {
                Text("SHOW")
                    .font(BomcadTheme.mono(9, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(.leading, 2)

                HStack(spacing: 5) {
                    Button {
                        blueprintXRay.toggle()
                    } label: {
                        Label("Blueprint", systemImage: "viewfinder")
                    }
                    .buttonStyle(GlassChipButtonStyle(isSelected: blueprintXRay, compact: true))

                    Button {
                        showRulers.toggle()
                    } label: {
                        Label("Rulers", systemImage: "ruler")
                    }
                    .buttonStyle(GlassChipButtonStyle(isSelected: showRulers, compact: true))

                    if !hiddenSolidIds.isEmpty || isolatedSolidId != nil {
                        Button {
                            hiddenSolidIds.removeAll()
                            isolatedSolidId = nil
                        } label: {
                            let label = isolatedSolidId != nil
                                ? "Show all"
                                : "Show all (\(hiddenSolidIds.count))"
                            Label(label, systemImage: "eye")
                        }
                        .buttonStyle(GlassChipButtonStyle(isSelected: true, accentTint: BomcadTheme.accent, compact: true))
                    }
                }
            }
        }
        .frostedHUD(cornerRadius: 11, paddingHorizontal: 10, paddingVertical: 9)
    }

    // MARK: 3D HUD — Top-Left Pick Readout Card

    private func pickReadoutCard(_ pick: PickRayResult) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top, spacing: 8) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(pick.solid.isEmpty ? pick.bodyName : pick.solid)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .lineLimit(2)

                    if !pick.bodyName.isEmpty && pick.bodyName != pick.solid {
                        Text(pick.bodyName)
                            .font(BomcadTheme.mono(10.5, weight: .regular))
                            .foregroundStyle(BomcadTheme.textSecondary)
                            .lineLimit(1)
                    }
                }

                Spacer(minLength: 4)

                Button {
                    activePick = nil
                    store.selectedSolidName = nil
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 10, weight: .bold))
                        .foregroundStyle(BomcadTheme.textTertiary)
                        .frame(width: 20, height: 20)
                }
                .buttonStyle(.plain)
            }

            // Provenance & B-Rep Metadata Badges
            HStack(spacing: 5) {
                if let matId = pick.materialId, !matId.isEmpty {
                    Button {
                        store.selectedMaterialId = matId
                        showInspector = true
                    } label: {
                        MonospaceBadge(matId, tint: BomcadTheme.accent, fontSize: 10.5)
                    }
                    .buttonStyle(.plain)
                    .help("Inspect material \(matId)")
                }

                if let faceIdx = pick.faceIndex {
                    MonospaceBadge("Face #\(faceIdx)", tint: BomcadTheme.textSecondary, fontSize: 10.5)
                }

                if let source = pick.faceSource, !source.isEmpty {
                    Button {
                        ExternalAppLauncher.copyToPasteboard(source)
                        store.showToast("Copied \(source)")
                    } label: {
                        MonospaceBadge(source, tint: BomcadTheme.linkBlue, fontSize: 10.5)
                    }
                    .buttonStyle(.plain)
                    .help("Source provenance (click to copy)")
                }
            }

            if let feat = pick.featureLabel, !feat.isEmpty {
                Text(feat)
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(BomcadTheme.textSecondary)
            }

            // Exact XYZ coordinates
            if pick.point.count >= 3 {
                HStack(spacing: 10) {
                    coordChip(axis: "X", value: pick.point[0], tint: Color(hex: 0xE85D5D))
                    coordChip(axis: "Y", value: pick.point[1], tint: Color(hex: 0x52C47C))
                    coordChip(axis: "Z", value: pick.point[2], tint: Color(hex: 0x549BF5))
                }
            }

            // Actions Row: Copy | Hide | Isolate | Check Fit with…
            HStack(spacing: 5) {
                Button {
                    let payload = pick.pickText.isEmpty
                        ? formatPickSummary(pick)
                        : pick.pickText
                    ExternalAppLauncher.copyToPasteboard(payload)
                    store.showToast("Copied pick readout")
                } label: {
                    Label("Copy", systemImage: "doc.on.doc")
                }
                .buttonStyle(GlassChipButtonStyle(compact: true))

                Button {
                    hiddenSolidIds.insert(pick.solid)
                    activePick = nil
                } label: {
                    Label("Hide", systemImage: "eye.slash")
                }
                .buttonStyle(GlassChipButtonStyle(compact: true))

                Button {
                    if isolatedSolidId == pick.solid {
                        isolatedSolidId = nil
                    } else {
                        isolatedSolidId = pick.solid
                    }
                } label: {
                    Label(isolatedSolidId == pick.solid ? "Unisolate" : "Isolate", systemImage: "scope")
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: isolatedSolidId == pick.solid, compact: true))

                Button {
                    openFitFromPickedSolid(pick.solid)
                } label: {
                    Label("Check Fit…", systemImage: "ruler")
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: true, accentTint: BomcadTheme.fitHostMagenta, compact: true))
            }
        }
        .frame(maxWidth: 360, alignment: .leading)
        .frostedHUD(cornerRadius: 11, paddingHorizontal: 12, paddingVertical: 10)
    }

    private func coordChip(axis: String, value: Double, tint: Color) -> some View {
        HStack(spacing: 3) {
            Text(axis)
                .font(BomcadTheme.mono(10, weight: .bold))
                .foregroundStyle(tint)
            Text(String(format: "%.2f", value))
                .font(BomcadTheme.mono(11, weight: .medium))
                .monospacedDigit()
                .foregroundStyle(BomcadTheme.textPrimary)
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 3)
        .background(Color.black.opacity(0.24), in: RoundedRectangle(cornerRadius: 5, style: .continuous))
    }

    private func formatPickSummary(_ pick: PickRayResult) -> String {
        var parts = [pick.solid]
        if let matId = pick.materialId { parts.append("[\(matId)]") }
        if let face = pick.faceIndex { parts.append("face#\(face)") }
        if let src = pick.faceSource { parts.append(src) }
        if pick.point.count >= 3 {
            parts.append(String(format: "(%.2f, %.2f, %.2f) mm", pick.point[0], pick.point[1], pick.point[2]))
        }
        return parts.joined(separator: " · ")
    }

    // MARK: 3D HUD — Solid Finder Popover (Under ViewCube)

    private var solidFinderPopover: some View {
        let descriptors = loadedScene?.meshDescriptors ?? []
        let q = solidFinderQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let filtered = q.isEmpty
            ? descriptors
            : descriptors.filter {
                $0.id.lowercased().contains(q)
                    || $0.name.lowercased().contains(q)
                    || $0.bodyName.lowercased().contains(q)
                    || ($0.materialId?.lowercased().contains(q) ?? false)
            }

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11))
                    .foregroundStyle(BomcadTheme.textTertiary)
                TextField("Find solid in scene…", text: $solidFinderQuery)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12))
                    .foregroundStyle(BomcadTheme.textPrimary)
                Text("\(filtered.count)")
                    .font(BomcadTheme.mono(10, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textTertiary)
                Button {
                    showSolidFinder = false
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 9.5, weight: .bold))
                        .foregroundStyle(BomcadTheme.textTertiary)
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(Color.black.opacity(0.28), in: RoundedRectangle(cornerRadius: 6, style: .continuous))

            ScrollView {
                LazyVStack(spacing: 2) {
                    ForEach(filtered.prefix(200)) { mesh in
                        let isHidden = hiddenSolidIds.contains(mesh.id)
                        let isSelected = (store.selectedSolidName == mesh.id || activePick?.solid == mesh.id)

                        HStack(spacing: 7) {
                            Circle()
                                .fill(Color(.sRGB, red: Double(mesh.colorRGBA.x), green: Double(mesh.colorRGBA.y), blue: Double(mesh.colorRGBA.z), opacity: 1.0))
                                .frame(width: 9, height: 9)
                                .overlay(Circle().strokeBorder(Color.white.opacity(0.25), lineWidth: 0.5))

                            VStack(alignment: .leading, spacing: 1) {
                                Text(mesh.name)
                                    .font(.system(size: 11.5, weight: isSelected ? .semibold : .regular))
                                    .foregroundStyle(isHidden ? BomcadTheme.textTertiary : BomcadTheme.textPrimary)
                                    .lineLimit(1)
                                if let matId = mesh.materialId {
                                    Text(matId)
                                        .font(BomcadTheme.mono(9.5, weight: .regular))
                                        .foregroundStyle(BomcadTheme.textTertiary)
                                }
                            }

                            Spacer(minLength: 4)

                            Button {
                                if isHidden {
                                    hiddenSolidIds.remove(mesh.id)
                                } else {
                                    hiddenSolidIds.insert(mesh.id)
                                }
                            } label: {
                                Image(systemName: isHidden ? "eye.slash" : "eye")
                                    .font(.system(size: 10.5))
                                    .foregroundStyle(isHidden ? BomcadTheme.textTertiary : BomcadTheme.textSecondary)
                            }
                            .buttonStyle(.plain)
                        }
                        .padding(.horizontal, 7)
                        .padding(.vertical, 5)
                        .background(
                            RoundedRectangle(cornerRadius: 6, style: .continuous)
                                .fill(isSelected ? BomcadTheme.accent.opacity(0.18) : Color.clear)
                        )
                        .contentShape(Rectangle())
                        .onTapGesture {
                            store.selectedSolidName = mesh.id
                            if let matId = mesh.materialId {
                                store.selectedMaterialId = matId
                            }
                            cadController.frameSolid(id: mesh.id, animated: true)
                        }
                    }
                }
            }
            .frame(maxHeight: 240)
        }
        .frame(width: 248)
        .frostedHUD(cornerRadius: 11, paddingHorizontal: 10, paddingVertical: 9)
    }

    // MARK: 3D HUD — Section Plane Control Card + Live 2D Contour Plot

    private var sectionBoundsRange: ClosedRange<Float> {
        let minV = cadController.sceneBoundsMin
        let maxV = cadController.sceneBoundsMax
        let lo: Float
        let hi: Float
        switch sectionAxis {
        case .x: lo = minV.x; hi = maxV.x
        case .y: lo = minV.y; hi = maxV.y
        case .z: lo = minV.z; hi = maxV.z
        }
        if hi - lo < 1.0 {
            return -50...50
        }
        return lo...hi
    }

    private var sectionPlaneControlCard: some View {
        let range = sectionBoundsRange

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text("SECTION PLANE")
                    .font(BomcadTheme.mono(9.5, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textSecondary)

                Spacer()

                // X | Y | Z Axis Picker
                HStack(spacing: 2) {
                    ForEach(SectionAxis.allCases) { axis in
                        let selected = (sectionAxis == axis)
                        Button {
                            sectionAxis = axis
                            initializeSectionOffsetToCenter()
                            scheduleSectionContourCompute()
                        } label: {
                            Text(axis.displayName)
                                .font(BomcadTheme.mono(10.5, weight: .bold))
                                .foregroundStyle(selected ? BomcadTheme.accentInk : BomcadTheme.textSecondary)
                                .frame(width: 24, height: 20)
                                .background(
                                    RoundedRectangle(cornerRadius: 4.5, style: .continuous)
                                        .fill(selected ? BomcadTheme.accent : Color.white.opacity(0.05))
                                )
                        }
                        .buttonStyle(.plain)
                    }
                }

                Button {
                    sectionFlipped.toggle()
                    scheduleSectionContourCompute()
                } label: {
                    Label("Flip", systemImage: "arrow.left.arrow.right")
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: sectionFlipped, compact: true))
            }

            HStack(spacing: 8) {
                Slider(
                    value: Binding(
                        get: { Double(min(max(sectionOffset, range.lowerBound), range.upperBound)) },
                        set: { newVal in
                            sectionOffset = Float(newVal)
                            scheduleSectionContourCompute()
                        }
                    ),
                    in: Double(range.lowerBound)...Double(range.upperBound)
                )
                .tint(BomcadTheme.accent)

                Text(formatMM(sectionOffset, decimals: 1, signed: true))
                    .font(BomcadTheme.mono(11, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .frame(width: 68, alignment: .trailing)
            }

            // Live 2D Section Contour Mini-Plot
            if let section = store.lastSectionResult, !section.segments.isEmpty {
                SectionContourMiniPlot(section: section)
                    .frame(height: 112)
            }
        }
        .frame(width: 268)
        .frostedHUD(cornerRadius: 11, paddingHorizontal: 11, paddingVertical: 10)
    }

    private func initializeSectionOffsetToCenter() {
        let range = sectionBoundsRange
        sectionOffset = 0.5 * (range.lowerBound + range.upperBound)
    }

    private func scheduleSectionContourCompute() {
        sectionComputeTask?.cancel()
        guard sectionEnabled, !activeModelKey.isEmpty else { return }
        let key = activeModelKey
        let normal = sectionFlipped ? -sectionAxis.unitVector : sectionAxis.unitVector
        let offset = sectionFlipped ? -sectionOffset : sectionOffset
        sectionComputeTask = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(90))
            guard !Task.isCancelled else { return }
            _ = store.computeSection(modelKey: key, normal: normal, offsetMm: offset)
        }
    }

    // MARK: - Mode 2: Print Playback Stage (`PrintMetalView` + Vertical Rail + 2-Row Dock)

    private var printPlaybackStageView: some View {
        let telemetry = printController.telemetry
        let firstL = max(UInt32(1), printController.firstLayer)
        let lastL = max(firstL, printController.lastLayer)
        let totalSecs = max(printController.totalSeconds, loadedPrint?.totalSeconds ?? 0)

        return VStack(spacing: 0) {
            // Live Metal Print Stage + Overlays
            ZStack {
                BomcadTheme.stageGradient

                PrintMetalView(
                    printBuffers: loadedPrint?.pointer,
                    printRevision: printRevision,
                    controller: printController,
                    isPlaying: $printIsPlaying,
                    currentTime: $printCurrentTime,
                    currentLayer: $printCurrentLayer,
                    playbackSpeed: printSpeed,
                    cameraMode: printCameraMode,
                    colorMode: printColorMode,
                    sliceFocus: printSliceFocus,
                    kindFilterMask: printKindMask.rawValue
                )

                if loadedPrint == nil {
                    VStack(spacing: 10) {
                        Image(systemName: "printer")
                            .font(.system(size: 32, weight: .light))
                            .foregroundStyle(BomcadTheme.textPrimary.opacity(0.7))
                        Text(store.plates.isEmpty ? "No print plates in this project" : "Select a print plate to inspect toolpaths")
                            .font(.system(size: 13, weight: .medium))
                            .foregroundStyle(BomcadTheme.textPrimary)
                    }
                    .frostedHUD(cornerRadius: 12, paddingHorizontal: 18, paddingVertical: 14)
                }

                // Top-Left: Plate Switcher + Layer Telemetry Card | Top-Right: ViewCube
                VStack(spacing: 0) {
                    HStack(alignment: .top, spacing: 12) {
                        VStack(alignment: .leading, spacing: 8) {
                            if store.plates.count > 1 {
                                plateSwitcherMenu
                            }
                            printTelemetryCard(telemetry: telemetry, maxLayer: lastL)
                        }

                        Spacer(minLength: 12)

                        ViewCubeView(camera: printController.camera, size: 72)
                    }
                    .padding(.top, 12)
                    .padding(.horizontal, 12)

                    Spacer(minLength: 8)
                }

                // Right-Edge Vertical Layer Scrubber Rail
                if loadedPrint != nil && lastL > firstL {
                    HStack {
                        Spacer()
                        VerticalLayerScrubberRail(
                            currentLayer: $printCurrentLayer,
                            minLayer: firstL,
                            maxLayer: lastL,
                            onUserScrub: {
                                printIsPlaying = false
                            }
                        )
                        .padding(.trailing, 12)
                        .padding(.vertical, 92)
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            // Bottom 2-Row #171d21 Print Dock
            printBottomDock(totalSeconds: totalSecs)
        }
    }

    private var plateSwitcherMenu: some View {
        Menu {
            ForEach(store.plates) { plate in
                let isCurrent = (plate.id == activePlateId)
                Button {
                    selectedPlateId = plate.id
                    if !plate.material.isEmpty {
                        store.selectedMaterialId = plate.material
                    }
                    loadActivePrintIfNeeded(force: false)
                } label: {
                    let meta = [
                        plate.filament.isEmpty ? nil : plate.filament,
                        plate.layers > 0 ? "\(plate.layers)L" : nil,
                        plate.estimatedSeconds > 0 ? formatDuration(plate.estimatedSeconds) : nil
                    ].compactMap { $0 }.joined(separator: " · ")
                    Text(isCurrent ? "\(plate.label) (\(meta)) ✓" : "\(plate.label) (\(meta))")
                }
            }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "square.stack.3d.up.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(BomcadTheme.accent)
                Text(activePlate?.label ?? "Select Plate")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .lineLimit(1)
                Text("(\(store.plates.count))")
                    .font(BomcadTheme.mono(10.5, weight: .regular))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textTertiary)
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
            }
            .frostedHUD(cornerRadius: 9, paddingHorizontal: 10, paddingVertical: 6)
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize(horizontal: true, vertical: false)
    }

    private func printTelemetryCard(telemetry: PrintTelemetry, maxLayer: UInt32) -> some View {
        let features = loadedPrint?.metadata?.features ?? []
        let featIdx = Int(telemetry.featureId)
        let activeFeatureName = (featIdx >= 0 && featIdx < features.count) ? features[featIdx] : nil
        let grams = loadedPrint?.metadata?.filamentGrams ?? activePlate?.filamentGrams

        return VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text("Layer")
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(BomcadTheme.textSecondary)
                Text("\(printCurrentLayer)")
                    .font(BomcadTheme.mono(15, weight: .bold))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.accent)
                Text("/ \(maxLayer)")
                    .font(BomcadTheme.mono(12, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textSecondary)
            }

            HStack(spacing: 10) {
                HStack(spacing: 4) {
                    Image(systemName: "gauge.with.needle")
                        .font(.system(size: 10))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    Text("\(Int(telemetry.speed.rounded())) mm/s")
                        .font(BomcadTheme.mono(11, weight: .medium))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textPrimary)
                }

                if let grams, grams > 0 {
                    Text(String(format: "%.1f g", grams))
                        .font(BomcadTheme.mono(11, weight: .regular))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textSecondary)
                }
            }

            if let activeFeatureName, !activeFeatureName.isEmpty {
                Text(activeFeatureName)
                    .font(BomcadTheme.mono(10.5, weight: .medium))
                    .foregroundStyle(BomcadTheme.textSecondary)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color.white.opacity(0.06), in: RoundedRectangle(cornerRadius: 4, style: .continuous))
            }
        }
        .frostedHUD(cornerRadius: 10, paddingHorizontal: 11, paddingVertical: 8)
    }

    private func printBottomDock(totalSeconds: Float) -> some View {
        VStack(spacing: 8) {
            // Row 1: Play/Pause + Full-Width Orange Timeline Slider + HH:MM:SS / HH:MM:SS
            HStack(spacing: 12) {
                Button {
                    if !printIsPlaying && totalSeconds > 0 && printCurrentTime >= totalSeconds - 0.1 {
                        printCurrentTime = 0
                    }
                    printIsPlaying.toggle()
                } label: {
                    Image(systemName: printIsPlaying ? "pause.fill" : "play.fill")
                        .font(.system(size: 13, weight: .bold))
                        .foregroundStyle(BomcadTheme.accent)
                        .frame(width: 32, height: 28)
                        .background(BomcadTheme.accent.opacity(0.18), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 7, style: .continuous)
                                .strokeBorder(BomcadTheme.accent.opacity(0.45), lineWidth: 1)
                        )
                }
                .buttonStyle(.plain)
                .disabled(loadedPrint == nil)
                .help(printIsPlaying ? "Pause print simulation" : "Play print simulation")

                OrangeTimelineSlider(
                    value: $printCurrentTime,
                    range: 0...max(totalSeconds, 0.001),
                    onBeginDrag: {
                        printIsPlaying = false
                    }
                )
                .frame(height: 22)
                .disabled(loadedPrint == nil)

                Text("\(formatClock(printCurrentTime)) / \(formatClock(totalSeconds))")
                    .font(BomcadTheme.mono(12, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .fixedSize(horizontal: true, vertical: false)
            }

            // Row 2: Speed | View | Reset | Color Mode | Slice | Legend Filter Pills | Print Settings | Print CTA
            HStack(spacing: 7) {
                // Speed menu
                Menu {
                    ForEach(printSpeedChoices, id: \.self) { speed in
                        Button {
                            printSpeed = speed
                        } label: {
                            Text(printSpeed == speed ? "\(Int(speed))× ✓" : "\(Int(speed))×")
                        }
                    }
                } label: {
                    HStack(spacing: 4) {
                        Text("\(Int(printSpeed))×")
                            .font(BomcadTheme.mono(11.5, weight: .semibold))
                            .monospacedDigit()
                        Image(systemName: "chevron.down")
                            .font(.system(size: 8.5, weight: .bold))
                    }
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 5)
                    .background(Color.white.opacity(0.05), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(BomcadTheme.hairline, lineWidth: 1))
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()

                // Camera View Mode menu
                Menu {
                    ForEach(PrintCameraMode.allCases) { camMode in
                        Button {
                            printCameraMode = camMode
                        } label: {
                            Text(printCameraMode == camMode ? "\(camMode.displayName) ✓" : camMode.displayName)
                        }
                    }
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: "video")
                            .font(.system(size: 10.5))
                        Text(printCameraMode.displayName)
                            .font(.system(size: 11.5, weight: .medium))
                        Image(systemName: "chevron.down")
                            .font(.system(size: 8.5, weight: .bold))
                    }
                    .foregroundStyle(BomcadTheme.textSecondary)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 5)
                    .background(Color.white.opacity(0.05), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(BomcadTheme.hairline, lineWidth: 1))
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()

                // Reset camera
                Button("Reset") {
                    if printCameraMode == .wholePrinter {
                        printController.frameWholePrinter(animated: true)
                    } else {
                        printController.framePrint(animated: true)
                    }
                }
                .buttonStyle(GlassChipButtonStyle(compact: true))

                // Color Mode Segmented Pill (Type | Height | Filament)
                HStack(spacing: 2) {
                    ForEach(PrintColorMode.allCases) { cMode in
                        let selected = (printColorMode == cMode)
                        Button {
                            printColorMode = cMode
                        } label: {
                            Text(cMode.displayName)
                                .font(.system(size: 11, weight: selected ? .semibold : .medium))
                                .foregroundStyle(selected ? BomcadTheme.textPrimary : BomcadTheme.textSecondary)
                                .padding(.horizontal, 7)
                                .padding(.vertical, 4)
                                .background(
                                    RoundedRectangle(cornerRadius: 5, style: .continuous)
                                        .fill(selected ? BomcadTheme.cardHoverBg : Color.clear)
                                )
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(2)
                .background(BomcadTheme.tabBarWell, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 7, style: .continuous).strokeBorder(BomcadTheme.hairline, lineWidth: 1))

                // Slice Focus Toggle
                Button {
                    printSliceFocus.toggle()
                } label: {
                    Label("Slice", systemImage: "square.stack.3d.down.right")
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: printSliceFocus, compact: true))
                .help("Highlight current layer and ghost lower layers")

                // Clickable Color-Dot Legend Filter Pills (aligned to Metal shader palette)
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 4) {
                        roadKindFilterPill("Model", kind: .model, dotColor: Color(hex: 0xEE6C26))
                        roadKindFilterPill("Support", kind: .support, dotColor: Color(hex: 0x4B94F5))
                        roadKindFilterPill("Interface", kind: .interface, dotColor: Color(hex: 0x2FD096))
                        roadKindFilterPill("Bridge", kind: .bridge, dotColor: Color(hex: 0xEC5EC0))
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                // Print settings popover
                Button {
                    showPrintSettings.toggle()
                } label: {
                    Label("Settings", systemImage: "slider.horizontal.3")
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: showPrintSettings, compact: true))
                .fixedSize(horizontal: true, vertical: false)
                .popover(isPresented: $showPrintSettings, arrowEdge: .top) {
                    printSettingsPopover
                }

                // Prominent solid warm-orange Print CTA -> Bambu Studio
                Button {
                    openActivePlateInSlicer()
                } label: {
                    Label("Print", systemImage: "printer.fill")
                }
                .buttonStyle(OrangePrimaryButtonStyle(compact: true))
                .fixedSize(horizontal: true, vertical: false)
                .help("Open plate directly in \(ExternalAppLauncher.detectedSlicerName)")
                .accessibilityIdentifier("print.openInSlicer")
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(BomcadTheme.windowBg)
        .overlay(alignment: .top) {
            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(height: 1)
        }
    }

    private func roadKindFilterPill(_ label: String, kind: PrintRoadKindMask, dotColor: Color) -> some View {
        let active = printKindMask.contains(kind)
        return Button {
            if active {
                printKindMask.remove(kind)
            } else {
                printKindMask.insert(kind)
            }
        } label: {
            HStack(spacing: 4) {
                Circle()
                    .fill(dotColor)
                    .frame(width: 6.5, height: 6.5)
                    .opacity(active ? 1.0 : 0.3)
                Text(label)
                    .font(.system(size: 11, weight: active ? .medium : .regular))
                    .foregroundStyle(active ? BomcadTheme.textPrimary : BomcadTheme.textTertiary)
                    .lineLimit(1)
            }
            .fixedSize(horizontal: true, vertical: false)
            .padding(.horizontal, 7)
            .padding(.vertical, 4)
            .background(
                RoundedRectangle(cornerRadius: 6, style: .continuous)
                    .fill(active ? Color.white.opacity(0.06) : Color.clear)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 6, style: .continuous)
                    .strokeBorder(active ? BomcadTheme.hairlineStrong : BomcadTheme.hairline, lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
    }

    private var printSettingsPopover: some View {
        let processDict = (loadedPrint?.metadata?.process.isEmpty == false ? loadedPrint?.metadata?.process : nil)
            ?? activePlate?.process
            ?? [:]
        let sortedKeys = processDict.keys.sorted()

        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Print Settings")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                Spacer()
                if let plate = activePlate, !plate.filament.isEmpty {
                    MonospaceBadge(plate.filament, tint: BomcadTheme.accent, fontSize: 10)
                }
            }

            if sortedKeys.isEmpty {
                Text("No process metadata attached to this plate.")
                    .font(.system(size: 12))
                    .foregroundStyle(BomcadTheme.textSecondary)
                    .padding(.vertical, 8)
            } else {
                ScrollView {
                    VStack(spacing: 0) {
                        ForEach(sortedKeys, id: \.self) { key in
                            HStack(alignment: .firstTextBaseline, spacing: 12) {
                                Text(key.replacingOccurrences(of: "_", with: " "))
                                    .font(.system(size: 11.5))
                                    .foregroundStyle(BomcadTheme.textSecondary)
                                Spacer(minLength: 8)
                                Text(processDict[key] ?? "")
                                    .font(BomcadTheme.mono(11.5, weight: .medium))
                                    .monospacedDigit()
                                    .foregroundStyle(BomcadTheme.textPrimary)
                                    .multilineTextAlignment(.trailing)
                            }
                            .padding(.vertical, 5)
                            Rectangle()
                                .fill(BomcadTheme.hairline)
                                .frame(height: 1)
                        }
                    }
                }
                .frame(maxHeight: 280)
            }

            if let path = resolvedSlicerPathForActivePlate {
                HStack(spacing: 8) {
                    Text((path as NSString).lastPathComponent)
                        .font(BomcadTheme.mono(10.5, weight: .regular))
                        .foregroundStyle(BomcadTheme.textTertiary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer()
                    Button("Reveal") {
                        store.revealInFinder(path: path)
                    }
                    .buttonStyle(GlassChipButtonStyle(compact: true))
                }
            }
        }
        .padding(14)
        .frame(width: 320)
        .background(BomcadTheme.cardBg)
    }

    private var resolvedSlicerPathForActivePlate: String? {
        if let openPath = activePlate?.resolvedOpenPath, !openPath.isEmpty {
            return ThumbnailImageCache.shared.resolvePath(openPath, rootPath: store.overview.rootPath) ?? openPath
        }
        if let metaPath = loadedPrint?.metadata?.preferredSlicerPath, !metaPath.isEmpty {
            return ThumbnailImageCache.shared.resolvePath(metaPath, rootPath: store.overview.rootPath) ?? metaPath
        }
        if let replay = activePlate?.replayPath, !replay.isEmpty {
            return ThumbnailImageCache.shared.resolvePath(replay, rootPath: store.overview.rootPath) ?? replay
        }
        return nil
    }

    private func openActivePlateInSlicer() {
        guard let path = resolvedSlicerPathForActivePlate else {
            store.showToast("Sample print plates are virtual — open a local project folder to print in \(ExternalAppLauncher.detectedSlicerName)")
            return
        }
        store.openInSlicer(filePath: path)
    }

    // MARK: - Mode 3: Two-Part Interactive Fit Bench

    private var fitPullVector: SIMD3<Float> {
        if let pv = fitComputed?.pullVector, pv.count >= 3 {
            let v = SIMD3<Float>(Float(pv[0]), Float(pv[1]), Float(pv[2]))
            let len = simd_length(v)
            if len > 1e-4 { return v / len }
        }
        return SIMD3<Float>(0, 0, 1)
    }

    private var fitCaliperPoints: (SIMD3<Float>?, SIMD3<Float>?) {
        guard let computed = fitComputed,
              computed.pointA.count >= 3,
              computed.pointB.count >= 3 else {
            return (nil, nil)
        }
        let a = SIMD3<Float>(Float(computed.pointA[0]), Float(computed.pointA[1]), Float(computed.pointA[2]))
        let b = SIMD3<Float>(Float(computed.pointB[0]), Float(computed.pointB[1]), Float(computed.pointB[2]))
        return (a, b)
    }

    private var fitBenchStageView: some View {
        let caliper = fitCaliperPoints

        return VStack(spacing: 0) {
            fitSelectorToolbar

            ZStack {
                BomcadTheme.stageGradient

                CADMetalView(
                    sceneBuffers: loadedScene?.pointer,
                    sceneRevision: sceneRevision,
                    controller: fitController,
                    blueprintXRay: false,
                    showRulers: false,
                    showEdges: true,
                    sectionEnabled: false,
                    fitMode: true,
                    fitHostSolid: fitHostSolid.isEmpty ? nil : fitHostSolid,
                    fitMateSolid: fitMateSolid.isEmpty ? nil : fitMateSolid,
                    fitApart: fitApartOffset,
                    fitPullVector: fitPullVector,
                    fitCaliperA: caliper.0,
                    fitCaliperB: caliper.1,
                    isOrthographic: isOrthographic,
                    onPickRay: nil,
                    onHoverRay: nil
                )

                // Top-right ViewCube + Bottom-Left Clearance Readout Card
                VStack {
                    HStack(alignment: .top) {
                        Spacer()
                        ViewCubeView(camera: fitController.camera, size: 74)
                    }
                    .padding(12)

                    Spacer()

                    HStack(alignment: .bottom) {
                        fitClearanceReadoutCard
                        Spacer()
                        HStack(spacing: 6) {
                            Button {
                                frameFitPair()
                            } label: {
                                Label("Frame pair", systemImage: "scope")
                            }
                            .buttonStyle(GlassChipButtonStyle(compact: true))
                            .frostedHUD(cornerRadius: 9, paddingHorizontal: 4, paddingVertical: 4)

                            Button {
                                swapFitSolids()
                            } label: {
                                Label("Swap", systemImage: "arrow.left.arrow.right")
                            }
                            .buttonStyle(GlassChipButtonStyle(compact: true))
                            .frostedHUD(cornerRadius: 9, paddingHorizontal: 4, paddingVertical: 4)

                            Button {
                                fitController.frameAll(preset: .iso, animated: true)
                            } label: {
                                Label("Reset view", systemImage: "arrow.counterclockwise")
                            }
                            .buttonStyle(GlassChipButtonStyle(compact: true))
                            .frostedHUD(cornerRadius: 9, paddingHorizontal: 4, paddingVertical: 4)
                        }
                    }
                    .padding(12)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var fitSelectorToolbar: some View {
        let solids = loadedScene?.meshDescriptors ?? []

        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                // Pre-authored Fit Picker (all 31+ project fits)
                if !store.fits.isEmpty {
                    Menu {
                        ForEach(store.fits) { fit in
                            Button {
                                applyPreauthoredFit(fit)
                            } label: {
                                let gapStr = fit.measuredGapMm.map { formatMM($0, decimals: 3) } ?? fit.motion
                                Text("\(fit.title) [\(fit.status.uppercased()) · \(gapStr)]")
                            }
                        }
                    } label: {
                        HStack(spacing: 6) {
                            Circle()
                                .fill(BomcadTheme.statusColor(for: activePreauthoredFit?.status ?? "pass"))
                                .frame(width: 7, height: 7)
                            Text(activePreauthoredFit?.title ?? "Authored Fits (\(store.fits.count))")
                                .font(.system(size: 12, weight: .semibold))
                                .foregroundStyle(BomcadTheme.textPrimary)
                                .lineLimit(1)
                            Image(systemName: "chevron.up.chevron.down")
                                .font(.system(size: 9, weight: .semibold))
                                .foregroundStyle(BomcadTheme.textTertiary)
                        }
                        .padding(.horizontal, 9)
                        .padding(.vertical, 5)
                        .background(BomcadTheme.cardBg, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 7, style: .continuous).strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1))
                    }
                    .menuStyle(.borderlessButton)
                    .menuIndicator(.hidden)

                    Rectangle()
                        .fill(BomcadTheme.hairline)
                        .frame(width: 1, height: 20)
                }

                // Host Solid Picker (#fa64cc magenta)
                Menu {
                    ForEach(solids.prefix(300)) { solid in
                        Button {
                            selectedFitId = nil
                            fitHostSolid = solid.id
                            recomputeActiveFit()
                        } label: {
                            Text(solid.id == fitHostSolid ? "\(solid.name) ✓" : solid.name)
                        }
                    }
                } label: {
                    HStack(spacing: 5) {
                        Circle()
                            .fill(BomcadTheme.fitHostMagenta)
                            .frame(width: 7.5, height: 7.5)
                        Text("Host:")
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(BomcadTheme.textTertiary)
                        Text(fitHostSolid.isEmpty ? "Pick solid" : fitHostSolid)
                            .font(BomcadTheme.mono(11, weight: .medium))
                            .foregroundStyle(BomcadTheme.textPrimary)
                            .lineLimit(1)
                            .frame(maxWidth: 145, alignment: .leading)
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 5)
                    .background(BomcadTheme.fitHostMagenta.opacity(0.10), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 7, style: .continuous).strokeBorder(BomcadTheme.fitHostMagenta.opacity(0.35), lineWidth: 1))
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)

                // Mate Solid Picker (#65decf teal)
                Menu {
                    ForEach(solids.prefix(300)) { solid in
                        Button {
                            selectedFitId = nil
                            fitMateSolid = solid.id
                            recomputeActiveFit()
                        } label: {
                            Text(solid.id == fitMateSolid ? "\(solid.name) ✓" : solid.name)
                        }
                    }
                } label: {
                    HStack(spacing: 5) {
                        Circle()
                            .fill(BomcadTheme.fitMateTeal)
                            .frame(width: 7.5, height: 7.5)
                        Text("Mate:")
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(BomcadTheme.textTertiary)
                        Text(fitMateSolid.isEmpty ? "Pick solid" : fitMateSolid)
                            .font(BomcadTheme.mono(11, weight: .medium))
                            .foregroundStyle(BomcadTheme.textPrimary)
                            .lineLimit(1)
                            .frame(maxWidth: 145, alignment: .leading)
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 5)
                    .background(BomcadTheme.fitMateTeal.opacity(0.10), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 7, style: .continuous).strokeBorder(BomcadTheme.fitMateTeal.opacity(0.35), lineWidth: 1))
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)

                // Motion Class Picker (Static 0.15 | Sliding 0.25 | Press -0.05)
                Menu {
                    ForEach(FitMotionOption.allCases) { option in
                        Button {
                            fitMotion = option
                            recomputeActiveFit()
                        } label: {
                            Text(fitMotion == option ? "\(option.label) ✓" : option.label)
                        }
                    }
                } label: {
                    HStack(spacing: 4) {
                        Text(fitMotion.label)
                            .font(BomcadTheme.mono(11, weight: .medium))
                            .monospacedDigit()
                            .foregroundStyle(BomcadTheme.textPrimary)
                        Image(systemName: "chevron.down")
                            .font(.system(size: 8.5, weight: .bold))
                            .foregroundStyle(BomcadTheme.textTertiary)
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 5)
                    .background(Color.white.opacity(0.05), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 7, style: .continuous).strokeBorder(BomcadTheme.hairline, lineWidth: 1))
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)

                // Seated <-> Apart Animated Toggle
                HStack(spacing: 2) {
                    Button {
                        animateFitApart(apart: false)
                    } label: {
                        Text("Seated")
                            .font(.system(size: 11.5, weight: !fitIsApart ? .semibold : .medium))
                            .foregroundStyle(!fitIsApart ? BomcadTheme.accentInk : BomcadTheme.textSecondary)
                            .padding(.horizontal, 9)
                            .padding(.vertical, 4.5)
                            .background(
                                RoundedRectangle(cornerRadius: 5.5, style: .continuous)
                                    .fill(!fitIsApart ? BomcadTheme.accent : Color.clear)
                            )
                    }
                    .buttonStyle(.plain)

                    Button {
                        animateFitApart(apart: true)
                    } label: {
                        Text("Apart")
                            .font(.system(size: 11.5, weight: fitIsApart ? .semibold : .medium))
                            .foregroundStyle(fitIsApart ? BomcadTheme.accentInk : BomcadTheme.textSecondary)
                            .padding(.horizontal, 9)
                            .padding(.vertical, 4.5)
                            .background(
                                RoundedRectangle(cornerRadius: 5.5, style: .continuous)
                                    .fill(fitIsApart ? BomcadTheme.accent : Color.clear)
                            )
                    }
                    .buttonStyle(.plain)
                }
                .padding(2)
                .background(BomcadTheme.tabBarWell, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 7, style: .continuous).strokeBorder(BomcadTheme.hairline, lineWidth: 1))
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
        }
        .background(BomcadTheme.sidebarBg)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(height: 1)
        }
    }

    private var fitClearanceReadoutCard: some View {
        let statusRaw = fitComputed?.status ?? activePreauthoredFit?.status ?? "pass"
        let statusTint = BomcadTheme.statusColor(for: statusRaw)
        let gapValue = fitComputed?.measuredGapMm ?? activePreauthoredFit?.measuredGapMm
        let recommended = fitComputed?.recommendedAllowanceMm ?? activePreauthoredFit?.recommendedAllowanceMm ?? 0.15
        let dimensions = activePreauthoredFit?.dimensions ?? []
        let note = activePreauthoredFit?.note ?? ""

        return VStack(alignment: .leading, spacing: 10) {
            // Headline Status + Big Clearance Readout
            HStack(alignment: .center, spacing: 10) {
                Text(statusRaw.uppercased())
                    .font(BomcadTheme.mono(11, weight: .bold))
                    .foregroundStyle(BomcadTheme.accentInk)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 4)
                    .background(statusTint, in: RoundedRectangle(cornerRadius: 6, style: .continuous))

                if let gapValue {
                    Text(formatMM(gapValue, decimals: 3, signed: true))
                        .font(BomcadTheme.mono(20, weight: .bold))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textPrimary)
                } else {
                    Text("Select Host & Mate")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }

                Spacer(minLength: 4)

                VStack(alignment: .trailing, spacing: 1) {
                    Text("TARGET")
                        .font(BomcadTheme.mono(8.5, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    Text(formatMM(recommended, decimals: 2, signed: true))
                        .font(BomcadTheme.mono(11.5, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textSecondary)
                }
            }

            if let summary = fitComputed?.summary, !summary.isEmpty {
                Text(summary)
                    .font(.system(size: 12))
                    .foregroundStyle(BomcadTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            // Authored Dimension Table (Chosen vs Default/Nominal mm)
            if !dimensions.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text("DIMENSION")
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Text("CHOSEN")
                            .frame(width: 62, alignment: .trailing)
                        Text("DEFAULT")
                            .frame(width: 62, alignment: .trailing)
                    }
                    .font(BomcadTheme.mono(9, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)

                    Rectangle().fill(BomcadTheme.hairline).frame(height: 1)

                    ScrollView {
                        VStack(spacing: 4) {
                            ForEach(dimensions) { row in
                                HStack(spacing: 6) {
                                    Text(row.label)
                                        .font(.system(size: 11.5))
                                        .foregroundStyle(BomcadTheme.textPrimary)
                                        .lineLimit(1)
                                        .frame(maxWidth: .infinity, alignment: .leading)

                                    Text(formatMM(row.chosenMm, decimals: 2))
                                        .font(BomcadTheme.mono(11, weight: .semibold))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.accent)
                                        .frame(width: 62, alignment: .trailing)

                                    let defaultVal = row.recommendedMm ?? row.nominalMm
                                    Text(defaultVal.map { formatMM($0, decimals: 2) } ?? "—")
                                        .font(BomcadTheme.mono(11, weight: .regular))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textSecondary)
                                        .frame(width: 62, alignment: .trailing)
                                }
                            }
                        }
                    }
                    .frame(maxHeight: 130)
                }
                .padding(8)
                .background(Color.black.opacity(0.24), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            }

            if !note.isEmpty {
                Text(note)
                    .font(.system(size: 11.5))
                    .foregroundStyle(BomcadTheme.textSecondary)
                    .lineLimit(4)
            }
        }
        .frame(width: 348, alignment: .leading)
        .frostedHUD(cornerRadius: 11, paddingHorizontal: 13, paddingVertical: 11)
    }

    // MARK: - Mode 4: Native Engineering Drawing PDF Reader

    private var drawingPDFStageView: some View {
        let doc = resolvedActiveDrawing
        let resolvedURL: URL? = {
            guard let doc else { return nil }
            let candidate = !doc.absolutePath.isEmpty ? doc.absolutePath : doc.path
            if let path = ThumbnailImageCache.shared.resolvePath(candidate, rootPath: store.overview.rootPath) {
                return URL(fileURLWithPath: path)
            }
            return nil
        }()

        return VStack(spacing: 0) {
            // Drawing Toolbar
            HStack(spacing: 8) {
                if activeDrawings.count > 1 {
                    Menu {
                        ForEach(activeDrawings) { item in
                            Button {
                                selectedDrawingPath = item.path
                            } label: {
                                Text(item.path == doc?.path ? "\(item.title) ✓" : item.title)
                            }
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: "doc.richtext")
                                .foregroundStyle(BomcadTheme.accent)
                            Text(doc?.title ?? "Select Drawing")
                                .font(.system(size: 12, weight: .semibold))
                                .foregroundStyle(BomcadTheme.textPrimary)
                            Image(systemName: "chevron.down")
                                .font(.system(size: 9, weight: .bold))
                                .foregroundStyle(BomcadTheme.textTertiary)
                        }
                        .padding(.horizontal, 9)
                        .padding(.vertical, 5)
                        .background(BomcadTheme.cardBg, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                    }
                    .menuStyle(.borderlessButton)
                    .menuIndicator(.hidden)
                } else if let doc {
                    Image(systemName: "doc.richtext")
                        .font(.system(size: 12))
                        .foregroundStyle(BomcadTheme.accent)
                    Text(doc.title)
                        .font(.system(size: 12.5, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                    if doc.pages > 0 {
                        MonospaceBadge("\(doc.pages) pp", tint: BomcadTheme.textSecondary, fontSize: 10.5)
                    }
                }

                Spacer()

                HStack(spacing: 4) {
                    Button {
                        pdfController.zoomOut()
                    } label: {
                        Image(systemName: "minus.magnifyingglass")
                    }
                    .buttonStyle(GlassChipButtonStyle(compact: true))

                    Button("Fit") {
                        pdfController.zoomToFit()
                    }
                    .buttonStyle(GlassChipButtonStyle(compact: true))

                    Button {
                        pdfController.zoomIn()
                    } label: {
                        Image(systemName: "plus.magnifyingglass")
                    }
                    .buttonStyle(GlassChipButtonStyle(compact: true))
                }

                if let url = resolvedURL {
                    Button {
                        store.revealInFinder(path: url.path)
                    } label: {
                        Label("Finder", systemImage: "folder")
                    }
                    .buttonStyle(GlassChipButtonStyle(compact: true))
                }

                Button {
                    pdfController.printDocument()
                } label: {
                    Label("Print…", systemImage: "printer.fill")
                }
                .buttonStyle(OrangePrimaryButtonStyle(compact: true))
                .disabled(resolvedURL == nil)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .background(BomcadTheme.sidebarBg)
            .overlay(alignment: .bottom) {
                Rectangle().fill(BomcadTheme.hairline).frame(height: 1)
            }

            if let url = resolvedURL, FileManager.default.fileExists(atPath: url.path) {
                BomcadPDFView(url: url, controller: pdfController)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                VStack(spacing: 10) {
                    Image(systemName: "doc.richtext")
                        .font(.system(size: 32, weight: .light))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    Text("No engineering drawing PDF found for this material.")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(BomcadTheme.windowBg)
            }
        }
    }

    // MARK: - 3. Collapsible Right Material Inspector (320px, #1a2126)

    private var rightMaterialInspector: some View {
        VStack(spacing: 0) {
            HStack {
                Text("INSPECTOR")
                    .font(BomcadTheme.mono(10, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                Spacer()
                if let mat = activeMaterial {
                    MonospaceBadge(mat.id, tint: BomcadTheme.accent, fontSize: 10)
                }
            }
            .padding(.horizontal, 14)
            .frame(height: 36)
            .background(BomcadTheme.sidebarBg)
            .overlay(alignment: .bottom) {
                Rectangle().fill(BomcadTheme.hairline).frame(height: 1)
            }

            ScrollView {
                if let mat = activeMaterial {
                    VStack(alignment: .leading, spacing: 12) {
                        inspectorIdentityCard(mat)
                        inspectorStockCard(mat)
                        inspectorCostCard(mat)
                        inspectorWhereUsedCard(mat)
                        inspectorLinkedResourcesCard(mat)
                    }
                    .padding(12)
                } else {
                    VStack(spacing: 8) {
                        Image(systemName: "sidebar.right")
                            .font(.system(size: 24, weight: .light))
                            .foregroundStyle(BomcadTheme.textTertiary)
                        Text("Select a part or solid to inspect BOM, stock, cost, and drawings.")
                            .font(.system(size: 12))
                            .foregroundStyle(BomcadTheme.textTertiary)
                            .multilineTextAlignment(.center)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 48)
                    .padding(.horizontal, 20)
                }
            }
        }
        .frame(width: 320)
        .background(BomcadTheme.sidebarBg)
        .overlay(alignment: .leading) {
            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(width: 1)
        }
    }

    private func inspectorIdentityCard(_ mat: MaterialItem) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top, spacing: 10) {
                if let thumb = mat.thumbnailPath, !thumb.isEmpty {
                    BomcadThumbnailImage(
                        path: thumb,
                        rootPath: store.overview.rootPath,
                        fallbackSymbol: materialSymbol(for: mat),
                        contentMode: .fit,
                        iconSize: 18
                    )
                    .frame(width: 56, height: 42)
                    .background(Color(hex: 0x67747B))
                    .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1))
                }

                VStack(alignment: .leading, spacing: 3) {
                    Text(mat.displayName)
                        .font(.system(size: 13.5, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .fixedSize(horizontal: false, vertical: true)

                    if let short = mat.shortName, !short.isEmpty, mat.description != short {
                        Text(mat.description)
                            .font(.system(size: 11.5))
                            .foregroundStyle(BomcadTheme.textSecondary)
                            .lineLimit(3)
                    }
                }
            }

            // Kind / Acquisition / PCB badges
            HStack(spacing: 5) {
                MonospaceBadge(mat.kind.uppercased(), tint: BomcadTheme.textSecondary, fontSize: 9.5)
                MonospaceBadge(mat.acquisitionLabel, tint: BomcadTheme.accent, fontSize: 9.5)
                if let pcb = mat.pcb, !pcb.isEmpty {
                    MonospaceBadge("PCB", tint: BomcadTheme.okGreen, fontSize: 9.5)
                }
            }

            if let mpn = mat.manufacturerNumber, !mpn.isEmpty {
                inspectorMetadataRow(label: "Mfr #", value: mpn, copyable: true)
            }
            if let provider = mat.provider, !provider.isEmpty {
                inspectorMetadataRow(label: "Provider", value: provider, copyable: false)
            }
        }
        .padding(12)
        .background(BomcadTheme.cardBg, in: RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func inspectorMetadataRow(label: String, value: String, copyable: Bool) -> some View {
        HStack(spacing: 6) {
            Text(label)
                .font(.system(size: 11))
                .foregroundStyle(BomcadTheme.textTertiary)
            Spacer(minLength: 4)
            Text(value)
                .font(BomcadTheme.mono(11, weight: .medium))
                .foregroundStyle(BomcadTheme.textPrimary)
                .lineLimit(1)
                .truncationMode(.middle)
            if copyable {
                Button {
                    ExternalAppLauncher.copyToPasteboard(value)
                    store.showToast("Copied \(value)")
                } label: {
                    Image(systemName: "doc.on.doc")
                        .font(.system(size: 10))
                        .foregroundStyle(BomcadTheme.textTertiary)
                }
                .buttonStyle(.plain)
            }
        }
    }

    private func inspectorStockCard(_ mat: MaterialItem) -> some View {
        let stock = mat.stock
        let status = stock?.status ?? "unknown"
        let statusColor = BomcadTheme.statusColor(for: status)
        let unit = stock?.unit ?? "ea"

        return VStack(alignment: .leading, spacing: 9) {
            HStack {
                Text("Stock on Shelf")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                Spacer()
                MonospaceBadge(status.uppercased(), tint: statusColor, fontSize: 9.5)
            }

            HStack(spacing: 8) {
                stockMetricTile(
                    label: "On Hand",
                    value: stock?.onHand.map { formatCompactQty($0) } ?? "—",
                    unit: unit,
                    tint: BomcadTheme.textPrimary
                )
                stockMetricTile(
                    label: "Incoming",
                    value: formatCompactQty(stock?.incoming ?? 0),
                    unit: unit,
                    tint: (stock?.incoming ?? 0) > 0 ? BomcadTheme.linkBlue : BomcadTheme.textSecondary
                )
                stockMetricTile(
                    label: "Reserved",
                    value: formatCompactQty(stock?.reserved ?? 0),
                    unit: unit,
                    tint: (stock?.reserved ?? 0) > 0 ? BomcadTheme.warnAmber : BomcadTheme.textSecondary
                )
            }

            if let buildable = stock?.maxBuildable {
                HStack {
                    Text("Max buildable now")
                        .font(.system(size: 11))
                        .foregroundStyle(BomcadTheme.textSecondary)
                    Spacer()
                    Text("\(buildable)")
                        .font(BomcadTheme.mono(12, weight: .bold))
                        .monospacedDigit()
                        .foregroundStyle(buildable > 0 ? BomcadTheme.okGreen : BomcadTheme.warnAmber)
                }
            }

            // Quick + Receive and Count actions
            HStack(spacing: 6) {
                Button {
                    if activeStockAction == .receipt {
                        activeStockAction = nil
                    } else {
                        activeStockAction = .receipt
                        stockQuantityText = "1"
                        stockNoteText = ""
                    }
                } label: {
                    Label("Receive", systemImage: "plus")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: activeStockAction == .receipt, compact: true))

                Button {
                    if activeStockAction == .count {
                        activeStockAction = nil
                    } else {
                        activeStockAction = .count
                        stockQuantityText = stock?.onHand.map { formatCompactQty($0) } ?? "0"
                        stockNoteText = ""
                    }
                } label: {
                    Label("Count", systemImage: "number")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: activeStockAction == .count, compact: true))
            }

            if let action = activeStockAction {
                VStack(alignment: .leading, spacing: 7) {
                    Text(action == .receipt ? "Record Received Stock" : "Set Physical Shelf Count")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(BomcadTheme.accent)

                    HStack(spacing: 6) {
                        TextField("Qty", text: $stockQuantityText)
                            .textFieldStyle(.plain)
                            .font(BomcadTheme.mono(12, weight: .medium))
                            .monospacedDigit()
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .background(BomcadTheme.tabBarWell, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                            .frame(width: 78)

                        TextField("Note (optional)", text: $stockNoteText)
                            .textFieldStyle(.plain)
                            .font(.system(size: 11.5))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .background(BomcadTheme.tabBarWell, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                    }

                    HStack(spacing: 6) {
                        Button("Save") {
                            submitStockEvent(kind: action, for: mat)
                        }
                        .buttonStyle(OrangePrimaryButtonStyle(compact: true))

                        Button("Cancel") {
                            activeStockAction = nil
                        }
                        .buttonStyle(GlassChipButtonStyle(compact: true))
                    }
                }
                .padding(9)
                .background(Color.black.opacity(0.22), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(BomcadTheme.accent.opacity(0.35), lineWidth: 1)
                )
            }
        }
        .padding(12)
        .background(BomcadTheme.cardBg, in: RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func stockMetricTile(label: String, value: String, unit: String, tint: Color) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(.system(size: 10))
                .foregroundStyle(BomcadTheme.textTertiary)
            HStack(alignment: .firstTextBaseline, spacing: 2) {
                Text(value)
                    .font(BomcadTheme.mono(13.5, weight: .bold))
                    .monospacedDigit()
                    .foregroundStyle(tint)
                Text(unit)
                    .font(BomcadTheme.mono(9.5, weight: .regular))
                    .foregroundStyle(BomcadTheme.textTertiary)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .background(BomcadTheme.tabBarWell.opacity(0.75), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
    }

    private func submitStockEvent(kind: InlineStockActionKind, for mat: MaterialItem) {
        guard let qty = Double(stockQuantityText.trimmingCharacters(in: .whitespacesAndNewlines)),
              qty.isFinite, qty >= 0 else {
            store.showToast("Enter a valid quantity")
            return
        }
        let note = stockNoteText.trimmingCharacters(in: .whitespacesAndNewlines)
        _ = store.recordStockEvent(
            kind: kind.rawValue,
            materialId: mat.id,
            resourceId: mat.stock?.resourceId,
            quantity: qty,
            note: note.isEmpty ? nil : note
        )
        activeStockAction = nil
    }

    private func inspectorCostCard(_ mat: MaterialItem) -> some View {
        let cost = mat.cost
        let total = cost?.rollupTotalUsd ?? 0
        let partsUsd = cost?.rollupPartsUsd ?? 0
        let laborUsd = cost?.rollupLaborUsd ?? 0
        let minutes = cost?.rollupMinutes ?? 0
        let partsFrac = total > 0 ? min(1.0, max(0.0, partsUsd / total)) : 0

        return VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                Text("Unit Cost")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                Spacer()
                Text(cost?.costed == true ? formatUSD(total) : "Unpriced")
                    .font(BomcadTheme.mono(15, weight: .bold))
                    .monospacedDigit()
                    .foregroundStyle(cost?.costed == true ? BomcadTheme.textPrimary : BomcadTheme.textTertiary)
            }

            if let cost, cost.costed {
                // Parts vs Labor Split Bar
                GeometryReader { geo in
                    HStack(spacing: 2) {
                        RoundedRectangle(cornerRadius: 3, style: .continuous)
                            .fill(BomcadTheme.accent)
                            .frame(width: max(0, geo.size.width * partsFrac))
                        RoundedRectangle(cornerRadius: 3, style: .continuous)
                            .fill(BomcadTheme.linkBlue)
                            .frame(maxWidth: .infinity)
                    }
                }
                .frame(height: 6)

                HStack {
                    HStack(spacing: 4) {
                        Circle().fill(BomcadTheme.accent).frame(width: 6, height: 6)
                        Text("Parts \(formatUSD(partsUsd))")
                            .font(BomcadTheme.mono(10.5, weight: .medium))
                            .monospacedDigit()
                            .foregroundStyle(BomcadTheme.textSecondary)
                    }
                    Spacer()
                    HStack(spacing: 4) {
                        Circle().fill(BomcadTheme.linkBlue).frame(width: 6, height: 6)
                        Text("Labor \(formatUSD(laborUsd))")
                            .font(BomcadTheme.mono(10.5, weight: .medium))
                            .monospacedDigit()
                            .foregroundStyle(BomcadTheme.textSecondary)
                    }
                }

                if minutes > 0 {
                    HStack {
                        Text("Attended labor")
                            .font(.system(size: 11))
                            .foregroundStyle(BomcadTheme.textTertiary)
                        Spacer()
                        Text("\(String(format: "%.1f", minutes)) min")
                            .font(BomcadTheme.mono(11, weight: .medium))
                            .monospacedDigit()
                            .foregroundStyle(BomcadTheme.textSecondary)
                    }
                }

                if !cost.elements.isEmpty {
                    Button {
                        showCostElements.toggle()
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: showCostElements ? "chevron.down" : "chevron.right")
                                .font(.system(size: 9, weight: .semibold))
                            Text("\(cost.elements.count) cost \(cost.elements.count == 1 ? "element" : "elements")")
                                .font(.system(size: 11, weight: .medium))
                        }
                        .foregroundStyle(BomcadTheme.textSecondary)
                    }
                    .buttonStyle(.plain)

                    if showCostElements {
                        VStack(spacing: 4) {
                            ForEach(cost.elements) { el in
                                HStack(spacing: 6) {
                                    Text(el.label)
                                        .font(.system(size: 11))
                                        .foregroundStyle(BomcadTheme.textSecondary)
                                        .lineLimit(1)
                                    Spacer(minLength: 4)
                                    if let usd = el.usd {
                                        Text(formatUSD(usd))
                                            .font(BomcadTheme.mono(10.5, weight: .medium))
                                            .monospacedDigit()
                                            .foregroundStyle(BomcadTheme.textPrimary)
                                    } else if let min = el.minutes {
                                        Text("\(String(format: "%.1f", min))m")
                                            .font(BomcadTheme.mono(10.5, weight: .medium))
                                            .monospacedDigit()
                                            .foregroundStyle(BomcadTheme.textPrimary)
                                    }
                                }
                            }
                        }
                        .padding(8)
                        .background(BomcadTheme.tabBarWell.opacity(0.65), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                    }
                }
            }
        }
        .padding(12)
        .background(BomcadTheme.cardBg, in: RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func inspectorWhereUsedCard(_ mat: MaterialItem) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("Where Used")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                Spacer()
                Text("\(mat.whereUsed.count)")
                    .font(BomcadTheme.mono(10.5, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textTertiary)
            }

            if mat.whereUsed.isEmpty {
                Text(mat.bomItems.isEmpty ? "Standalone catalog material" : "Top-level assembly (\(mat.bomItems.count) child items)")
                    .font(.system(size: 11.5))
                    .foregroundStyle(BomcadTheme.textTertiary)
            } else {
                VStack(spacing: 4) {
                    ForEach(mat.whereUsed) { ref in
                        Button {
                            if let parent = store.material(id: ref.materialId) {
                                selectMaterial(parent)
                            }
                        } label: {
                            HStack(spacing: 6) {
                                Text(ref.materialId)
                                    .font(BomcadTheme.mono(10.5, weight: .semibold))
                                    .foregroundStyle(BomcadTheme.accent)
                                Text(ref.description)
                                    .font(.system(size: 11.5))
                                    .foregroundStyle(BomcadTheme.textPrimary)
                                    .lineLimit(1)
                                Spacer(minLength: 4)
                                if let qty = ref.quantity {
                                    Text("×\(formatCompactQty(qty))")
                                        .font(BomcadTheme.mono(10.5, weight: .medium))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textSecondary)
                                }
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 6)
                            .background(Color.white.opacity(0.035), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
        .padding(12)
        .background(BomcadTheme.cardBg, in: RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func inspectorLinkedResourcesCard(_ mat: MaterialItem) -> some View {
        let linkedDocs = store.guides(forMaterial: mat.id)
        let linkedPlates = store.plates(forMaterial: mat.id)
        let linkedFits = store.fits(forMaterial: mat.id)

        return VStack(alignment: .leading, spacing: 8) {
            Text("Documents, Print & Fits")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(BomcadTheme.textPrimary)

            if linkedDocs.isEmpty && linkedPlates.isEmpty && linkedFits.isEmpty {
                Text("No linked drawings, plates, or fits.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(BomcadTheme.textTertiary)
            } else {
                VStack(spacing: 5) {
                    ForEach(linkedDocs) { doc in
                        inspectorLinkButton(
                            icon: doc.isDrawing ? "doc.richtext" : "book.closed",
                            tint: BomcadTheme.linkBlue,
                            title: doc.title,
                            badge: doc.isDrawing ? "Drawing" : "Guide"
                        ) {
                            if doc.isDrawing {
                                selectedDrawingPath = doc.path
                                setSubMode(.drawing)
                            } else {
                                store.openGuideTab(guidePath: doc.path)
                            }
                        }
                    }

                    ForEach(linkedPlates) { plate in
                        inspectorLinkButton(
                            icon: "printer",
                            tint: BomcadTheme.accent,
                            title: plate.label,
                            badge: plate.layers > 0 ? "\(plate.layers)L" : "Print"
                        ) {
                            selectedPlateId = plate.id
                            store.openPrintTab(plateId: plate.id, materialId: mat.id)
                        }
                    }

                    ForEach(linkedFits) { fit in
                        inspectorLinkButton(
                            icon: "ruler",
                            tint: BomcadTheme.statusColor(for: fit.status),
                            title: fit.title,
                            badge: fit.status.uppercased()
                        ) {
                            applyPreauthoredFit(fit)
                            setSubMode(.fit)
                        }
                    }
                }
            }
        }
        .padding(12)
        .background(BomcadTheme.cardBg, in: RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func inspectorLinkButton(
        icon: String,
        tint: Color,
        title: String,
        badge: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 7) {
                Image(systemName: icon)
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(tint)
                    .frame(width: 16)
                Text(title)
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .lineLimit(1)
                Spacer(minLength: 4)
                MonospaceBadge(badge, tint: tint, fontSize: 9.5)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .background(Color.white.opacity(0.035), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(BomcadTheme.hairline, lineWidth: 1))
        }
        .buttonStyle(.plain)
    }

    // MARK: - Scene, Print, Fit & Capture Lifecycle Helpers

    private func syncContextFromActiveTab() {
        guard let tab = store.activeTab else { return }
        switch tab.kind {
        case .part3D(let materialId, _):
            if !materialId.isEmpty {
                store.selectedMaterialId = materialId
            }
            fallbackSubMode = tab.subMode
        case .printPlate(let plateId, let materialId):
            if !plateId.isEmpty {
                selectedPlateId = plateId
            }
            if let materialId, !materialId.isEmpty {
                store.selectedMaterialId = materialId
            }
            fallbackSubMode = .print
        case .fitPair(let fitId, _, let hostSolid, let mateSolid):
            selectedFitId = fitId
            if let fitId, let fit = store.fits.first(where: { $0.id == fitId }) {
                applyPreauthoredFit(fit)
            } else {
                fitHostSolid = hostSolid
                fitMateSolid = mateSolid
                recomputeActiveFit()
            }
            fallbackSubMode = .fit
        default:
            break
        }
    }

    private func ensureInitialSceneAndPrintLoaded() {
        loadActiveSceneIfNeeded(force: false)
        if activeSubMode == .print {
            loadActivePrintIfNeeded(force: false)
        } else if activeSubMode == .fit {
            initializeFitSelectionIfNeeded()
        }
    }

    private func loadActiveSceneIfNeeded(force: Bool) {
        let key = activeModelKey
        guard !key.isEmpty else {
            loadedScene = nil
            loadedSceneKey = ""
            return
        }
        if !force && key == loadedSceneKey && loadedScene != nil {
            return
        }
        if let box = store.loadScene(modelKey: key) {
            loadedScene = box
            loadedSceneKey = key
            sceneRevision &+= 1
            activePick = nil
            hiddenSolidIds.removeAll()
            isolatedSolidId = nil
        }
    }

    private func loadActivePrintIfNeeded(force: Bool) {
        let plateId = activePlateId
        guard !plateId.isEmpty else {
            loadedPrint = nil
            loadedPrintKey = ""
            return
        }
        if !force && plateId == loadedPrintKey && loadedPrint != nil {
            return
        }
        if let box = store.loadPrintPlayback(id: plateId) {
            loadedPrint = box
            loadedPrintKey = plateId
            printRevision &+= 1
            printIsPlaying = false
            printCurrentTime = box.totalSeconds
            printCurrentLayer = max(1, box.lastLayer)
            if let pending = store.pendingPrintLayer {
                printCurrentLayer = UInt32(max(1, pending))
                store.pendingPrintLayer = nil
            }
        }
    }

    private func initializeFitSelectionIfNeeded() {
        loadActiveSceneIfNeeded(force: false)
        if let fit = activePreauthoredFit {
            applyPreauthoredFit(fit)
            return
        }
        if let firstFit = store.fits.first, fitHostSolid.isEmpty, fitMateSolid.isEmpty {
            applyPreauthoredFit(firstFit)
            return
        }
        if fitHostSolid.isEmpty, let solids = loadedScene?.meshDescriptors, solids.count >= 2 {
            fitHostSolid = solids[0].id
            fitMateSolid = solids[1].id
            recomputeActiveFit()
        }
    }

    private func applyPreauthoredFit(_ fit: FitItem) {
        selectedFitId = fit.id
        if !fit.hostMaterial.isEmpty {
            store.selectedMaterialId = fit.hostMaterial
        }
        fitMotion = FitMotionOption.fromCoreString(fit.motion)
        fitIsApart = false
        fitApartOffset = 0

        if let mk = fit.modelKey, !mk.isEmpty, mk != loadedSceneKey {
            if let box = store.loadScene(modelKey: mk) {
                loadedScene = box
                loadedSceneKey = mk
                sceneRevision &+= 1
            }
        }

        let solids = loadedScene?.meshDescriptors ?? []
        fitHostSolid = resolveSolidName(preferred: fit.hostSolid, materialId: fit.hostMaterial, in: solids)
        fitMateSolid = resolveSolidName(preferred: fit.mateSolid, materialId: fit.mateMaterial, in: solids, excluding: fitHostSolid)
        recomputeActiveFit()
    }

    private func resolveSolidName(
        preferred: String?,
        materialId: String,
        in solids: [MeshDescriptor],
        excluding: String? = nil
    ) -> String {
        if let preferred, !preferred.isEmpty {
            if solids.contains(where: { $0.id == preferred }) {
                return preferred
            }
            if let fuzzy = solids.first(where: { $0.id.localizedCaseInsensitiveContains(preferred) || $0.name.localizedCaseInsensitiveContains(preferred) }) {
                return fuzzy.id
            }
        }
        if !materialId.isEmpty,
           let byMat = solids.first(where: { $0.materialId == materialId && $0.id != excluding }) {
            return byMat.id
        }
        return preferred ?? ""
    }

    private func openFitFromPickedSolid(_ solidId: String) {
        selectedFitId = nil
        fitHostSolid = solidId
        if let solids = loadedScene?.meshDescriptors,
           let other = solids.first(where: { $0.id != solidId }) {
            fitMateSolid = other.id
        }
        setSubMode(.fit)
        recomputeActiveFit()
    }

    private func swapFitSolids() {
        let tmp = fitHostSolid
        fitHostSolid = fitMateSolid
        fitMateSolid = tmp
        fitIsApart = false
        fitApartOffset = 0
        recomputeActiveFit()
    }

    private func recomputeActiveFit() {
        let modelKey = activePreauthoredFit?.modelKey ?? activeModelKey
        guard !modelKey.isEmpty, !fitHostSolid.isEmpty, !fitMateSolid.isEmpty, fitHostSolid != fitMateSolid else {
            fitComputed = nil
            return
        }
        fitComputed = store.computeFit(
            modelKey: modelKey,
            solidA: fitHostSolid,
            solidB: fitMateSolid,
            motion: fitMotion.rawValue
        )
    }

    private func frameFitPair() {
        guard let solids = loadedScene?.meshDescriptors else { return }
        let pair = solids.filter { $0.id == fitHostSolid || $0.id == fitMateSolid }
        guard let first = pair.first else {
            fitController.frameAll(preset: .iso, animated: true)
            return
        }
        var bMin = first.boundsMin
        var bMax = first.boundsMax
        for m in pair.dropFirst() {
            bMin = simd_min(bMin, m.boundsMin)
            bMax = simd_max(bMax, m.boundsMax)
        }
        fitController.camera.frameBounds(min: bMin, max: bMax, padding: 1.35, animated: true)
        fitController.requestRedraw()
    }

    private func animateFitApart(apart: Bool) {
        fitIsApart = apart
        fitApartAnimTask?.cancel()

        let start = fitApartOffset
        let pullDist = Float(max(fitComputed?.pullDistanceMm ?? 24.0, 12.0))
        let target: Float = apart ? pullDist : 0.0

        fitApartAnimTask = Task { @MainActor in
            let steps = 18
            for step in 1...steps {
                guard !Task.isCancelled else { return }
                let t = Float(step) / Float(steps)
                let eased = 1.0 - pow(1.0 - t, 3.0)
                fitApartOffset = start + (target - start) * eased
                try? await Task.sleep(for: .milliseconds(16))
            }
            fitApartOffset = target
        }
    }

    private func registerCaptureHandler() {
        BomcadCaptureRegistry.shared.captureActiveViewport = { [self] in
            switch activeSubMode {
            case .view3D:
                if let data = cadController.capturePNG() {
                    return (data, workspaceTitle)
                }
            case .print:
                if let data = printController.capturePNG() {
                    return (data, workspaceTitle)
                }
            case .fit:
                if let data = fitController.capturePNG() {
                    return (data, "\(workspaceTitle)-fit")
                }
            case .drawing:
                break
            }
            if !activeModelKey.isEmpty, let fallback = store.renderPNG(modelKey: activeModelKey) {
                return (fallback, workspaceTitle)
            }
            return nil
        }
    }

    private func saveActivePicture() {
        BomcadCaptureRegistry.shared.saveActivePicture(store: store)
    }

    // MARK: - Formatting Helpers

    private func materialSymbol(for mat: MaterialItem) -> String {
        switch mat.acquisitionGroup {
        case "print_plate": return "printer"
        case "assembly": return "cube.transparent"
        case "made_to_order": return "wrench.and.screwdriver"
        case "off_the_shelf": return "shippingbox"
        default: return "cube"
        }
    }

    private func shortAcquisitionTag(_ group: String) -> String {
        switch group {
        case "print_plate": return "3DP"
        case "made_to_order": return "MTO"
        case "off_the_shelf": return "OTS"
        case "assembly": return "ASM"
        case "tooling": return "TLG"
        default: return "PRT"
        }
    }

    private func formatTriangleCount(_ tris: Int) -> String {
        if tris >= 1_000_000 {
            return String(format: "%.1fM tris", Double(tris) / 1_000_000.0)
        }
        if tris >= 1_000 {
            return String(format: "%.1fk tris", Double(tris) / 1_000.0)
        }
        return "\(tris) tris"
    }

    private func formatCompactQty(_ value: Double) -> String {
        if abs(value - value.rounded()) < 1e-4 {
            return "\(Int(value.rounded()))"
        }
        return String(format: "%.2f", value)
    }

    private func formatClock(_ seconds: Float) -> String {
        let clamped = max(0, Int(seconds.rounded()))
        let h = clamped / 3600
        let m = (clamped % 3600) / 60
        let s = clamped % 60
        return String(format: "%02d:%02d:%02d", h, m, s)
    }
}

// MARK: - 2-Column Sidebar Thumbnail Card (Warm Orange Double-Ring Active State)

private struct PartThumbnailCard: View {
    let title: String
    let code: String
    let thumbnailPath: String?
    let rootPath: String
    let fallbackSymbol: String
    let isSelected: Bool
    let statusColor: Color?
    let hasPrint: Bool
    let hasDrawing: Bool
    let hasFit: Bool
    var footerMeta: String? = nil
    let action: () -> Void

    @State private var isHovering: Bool = false

    var body: some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 5) {
                // 4:3 Neutral Slate Stage Tile with Orange Double-Ring Active Indicator
                ZStack {
                    Color(hex: 0x67747B)

                    BomcadThumbnailImage(
                        path: thumbnailPath,
                        rootPath: rootPath,
                        fallbackSymbol: fallbackSymbol,
                        contentMode: .fit,
                        iconSize: 20
                    )

                    // Top-left capability micro-badges
                    VStack {
                        HStack(spacing: 3) {
                            if hasPrint {
                                microIconBadge("printer.fill")
                            }
                            if hasDrawing {
                                microIconBadge("doc.richtext")
                            }
                            if hasFit {
                                microIconBadge("ruler")
                            }
                            Spacer()
                            if let statusColor {
                                Circle()
                                    .fill(statusColor)
                                    .frame(width: 6.5, height: 6.5)
                                    .overlay(Circle().strokeBorder(Color.black.opacity(0.45), lineWidth: 1))
                            }
                        }
                        .padding(5)
                        Spacer()
                    }
                }
                .aspectRatio(4.0 / 3.0, contentMode: .fit)
                .clipShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
                .overlay {
                    if isSelected {
                        RoundedRectangle(cornerRadius: 7, style: .continuous)
                            .strokeBorder(BomcadTheme.sidebarBg, lineWidth: 1.5)
                            .padding(-1.5)
                            .overlay(
                                RoundedRectangle(cornerRadius: 8.5, style: .continuous)
                                    .strokeBorder(BomcadTheme.accent, lineWidth: 2)
                                    .padding(-3.5)
                            )
                    } else {
                        RoundedRectangle(cornerRadius: 7, style: .continuous)
                            .strokeBorder(isHovering ? BomcadTheme.hairlineStrong : BomcadTheme.hairline, lineWidth: 1)
                    }
                }

                VStack(alignment: .leading, spacing: 1.5) {
                    Text(title)
                        .font(.system(size: 11.5, weight: isSelected ? .semibold : .medium))
                        .foregroundStyle(isSelected ? BomcadTheme.textPrimary : BomcadTheme.textSecondary)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)

                    HStack(spacing: 4) {
                        Text(code)
                            .font(BomcadTheme.mono(9.5, weight: .medium))
                            .monospacedDigit()
                            .foregroundStyle(isSelected ? BomcadTheme.accent : BomcadTheme.textTertiary)
                            .lineLimit(1)

                        if let footerMeta {
                            Spacer(minLength: 2)
                            Text(footerMeta)
                                .font(BomcadTheme.mono(9, weight: .regular))
                                .monospacedDigit()
                                .foregroundStyle(BomcadTheme.textTertiary)
                                .lineLimit(1)
                        }
                    }
                }
            }
            .padding(3)
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            isHovering = hovering
        }
    }

    private func microIconBadge(_ symbol: String) -> some View {
        Image(systemName: symbol)
            .font(.system(size: 8, weight: .bold))
            .foregroundStyle(BomcadTheme.textPrimary)
            .frame(width: 15, height: 15)
            .background(Color(hex: 0x11161A, opacity: 0.72), in: RoundedRectangle(cornerRadius: 4, style: .continuous))
    }
}

// MARK: - Live 2D Section Contour Mini-Plot

private struct SectionContourMiniPlot: View {
    let section: SectionResult

    var body: some View {
        ZStack(alignment: .topLeading) {
            RoundedRectangle(cornerRadius: 7, style: .continuous)
                .fill(Color(hex: 0x0E1317))
                .overlay(
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )

            Canvas { context, size in
                let pad: CGFloat = 10
                let drawW = max(size.width - pad * 2, 1)
                let drawH = max(size.height - pad * 2, 1)

                let minX = section.min2d.count >= 2 ? section.min2d[0] : -10
                let minY = section.min2d.count >= 2 ? section.min2d[1] : -10
                let maxX = section.max2d.count >= 2 ? section.max2d[0] : 10
                let maxY = section.max2d.count >= 2 ? section.max2d[1] : 10
                let spanX = max(maxX - minX, 1e-3)
                let spanY = max(maxY - minY, 1e-3)
                let scale = min(drawW / CGFloat(spanX), drawH / CGFloat(spanY))
                let offsetX = pad + (drawW - CGFloat(spanX) * scale) * 0.5
                let offsetY = pad + (drawH - CGFloat(spanY) * scale) * 0.5

                for seg in section.segments {
                    guard seg.a.count >= 2, seg.b.count >= 2 else { continue }
                    let p0 = CGPoint(
                        x: offsetX + CGFloat(seg.a[0] - minX) * scale,
                        y: size.height - (offsetY + CGFloat(seg.a[1] - minY) * scale)
                    )
                    let p1 = CGPoint(
                        x: offsetX + CGFloat(seg.b[0] - minX) * scale,
                        y: size.height - (offsetY + CGFloat(seg.b[1] - minY) * scale)
                    )

                    let col: Color
                    if seg.color.count >= 3 {
                        col = Color(
                            .sRGB,
                            red: Double(max(0.25, min(1.0, seg.color[0]))),
                            green: Double(max(0.25, min(1.0, seg.color[1]))),
                            blue: Double(max(0.25, min(1.0, seg.color[2]))),
                            opacity: 0.95
                        )
                    } else {
                        col = BomcadTheme.accent
                    }

                    var path = Path()
                    path.move(to: p0)
                    path.addLine(to: p1)
                    context.stroke(path, with: .color(col), lineWidth: 1.4)
                }
            }

            HStack(spacing: 4) {
                Text("\(section.solidsCut.count) cut")
                    .font(BomcadTheme.mono(9, weight: .semibold))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textSecondary)
                Text("·")
                    .foregroundStyle(BomcadTheme.textTertiary)
                Text("\(section.segments.count) segs")
                    .font(BomcadTheme.mono(9, weight: .regular))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textTertiary)
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 3)
        }
    }
}

// MARK: - Vertical Glass Layer Scrubber Rail (Print Mode)

private struct VerticalLayerScrubberRail: View {
    @Binding var currentLayer: UInt32
    let minLayer: UInt32
    let maxLayer: UInt32
    let onUserScrub: () -> Void

    var body: some View {
        VStack(spacing: 6) {
            Button {
                onUserScrub()
                currentLayer = min(maxLayer, currentLayer + 1)
            } label: {
                Image(systemName: "chevron.up")
                    .font(.system(size: 10.5, weight: .bold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .frame(width: 24, height: 22)
                    .background(Color.white.opacity(0.06), in: RoundedRectangle(cornerRadius: 5, style: .continuous))
            }
            .buttonStyle(.plain)
            .help("Next layer")

            Text("\(maxLayer)")
                .font(BomcadTheme.mono(9.5, weight: .semibold))
                .monospacedDigit()
                .foregroundStyle(BomcadTheme.textSecondary)

            GeometryReader { geo in
                let h = max(geo.size.height, 1)
                let span = Double(max(Int(maxLayer) - Int(minLayer), 1))
                let frac = max(0.0, min(1.0, Double(Int(currentLayer) - Int(minLayer)) / span))
                let fillH = CGFloat(frac) * h

                ZStack(alignment: .bottom) {
                    Capsule()
                        .fill(Color.white.opacity(0.12))
                        .frame(width: 5)

                    Capsule()
                        .fill(BomcadTheme.accent)
                        .frame(width: 5, height: max(5, fillH))

                    Circle()
                        .fill(BomcadTheme.accent)
                        .frame(width: 14, height: 14)
                        .overlay(Circle().strokeBorder(BomcadTheme.textPrimary, lineWidth: 1.5))
                        .shadow(color: BomcadTheme.accent.opacity(0.55), radius: 4, x: 0, y: 1)
                        .offset(y: -(max(0, min(h - 14, fillH - 7))))
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .contentShape(Rectangle())
                .gesture(
                    DragGesture(minimumDistance: 0)
                        .onChanged { value in
                            onUserScrub()
                            let clampedY = max(0, min(h, value.location.y))
                            let nextFrac = 1.0 - Double(clampedY / h)
                            let target = UInt32(round(Double(minLayer) + nextFrac * span))
                            currentLayer = max(minLayer, min(maxLayer, target))
                        }
                )
            }
            .frame(minWidth: 22, maxWidth: 22, minHeight: 140)

            Text("\(minLayer)")
                .font(BomcadTheme.mono(9.5, weight: .semibold))
                .monospacedDigit()
                .foregroundStyle(BomcadTheme.textSecondary)

            Button {
                onUserScrub()
                currentLayer = max(minLayer, currentLayer > minLayer ? currentLayer - 1 : minLayer)
            } label: {
                Image(systemName: "chevron.down")
                    .font(.system(size: 10.5, weight: .bold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .frame(width: 24, height: 22)
                    .background(Color.white.opacity(0.06), in: RoundedRectangle(cornerRadius: 5, style: .continuous))
            }
            .buttonStyle(.plain)
            .help("Previous layer")
        }
        .frostedHUD(cornerRadius: 12, paddingHorizontal: 8, paddingVertical: 8)
    }
}

// MARK: - Warm Orange Print Timeline Slider

private struct OrangeTimelineSlider: View {
    @Binding var value: Float
    let range: ClosedRange<Float>
    var onBeginDrag: () -> Void

    @State private var isDragging: Bool = false

    var body: some View {
        GeometryReader { geo in
            let w = max(geo.size.width, 1)
            let span = max(range.upperBound - range.lowerBound, 1e-5)
            let frac = CGFloat(max(0, min(1, (value - range.lowerBound) / span)))
            let thumbX = frac * w

            ZStack(alignment: .leading) {
                Capsule()
                    .fill(Color.white.opacity(0.12))
                    .frame(height: 5)

                Capsule()
                    .fill(BomcadTheme.accent)
                    .frame(width: max(0, thumbX), height: 5)

                Circle()
                    .fill(BomcadTheme.accent)
                    .frame(width: isDragging ? 15 : 13, height: isDragging ? 15 : 13)
                    .overlay(Circle().strokeBorder(BomcadTheme.textPrimary, lineWidth: 1.5))
                    .shadow(color: BomcadTheme.accent.opacity(0.5), radius: 4, x: 0, y: 1)
                    .offset(x: max(0, min(w - 13, thumbX - 6.5)))
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .contentShape(Rectangle())
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { drag in
                        if !isDragging {
                            isDragging = true
                            onBeginDrag()
                        }
                        let nextFrac = Float(max(0, min(1, drag.location.x / w)))
                        value = range.lowerBound + nextFrac * span
                    }
                    .onEnded { _ in
                        isDragging = false
                    }
            )
        }
    }
}

// MARK: - Native PDFKit Reader for Engineering Drawings

@MainActor
private final class BomcadPDFController {
    weak var pdfView: PDFView?

    func zoomIn() {
        pdfView?.zoomIn(nil)
    }

    func zoomOut() {
        pdfView?.zoomOut(nil)
    }

    func zoomToFit() {
        pdfView?.autoScales = true
    }

    func printDocument() {
        guard let pdfView, let doc = pdfView.document else { return }
        let printInfo = NSPrintInfo.shared.copy() as? NSPrintInfo ?? NSPrintInfo()
        printInfo.horizontalPagination = .fit
        printInfo.verticalPagination = .fit
        printInfo.isHorizontallyCentered = true
        printInfo.isVerticallyCentered = true
        if let op = doc.printOperation(for: printInfo, scalingMode: .pageScaleToFit, autoRotate: true) {
            op.showsPrintPanel = true
            op.showsProgressPanel = true
            op.run()
        }
    }
}

private struct BomcadPDFView: NSViewRepresentable {
    let url: URL
    let controller: BomcadPDFController

    final class Coordinator {
        var loadedURL: URL?
    }

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeNSView(context: Context) -> PDFView {
        let view = PDFView(frame: .zero)
        view.autoScales = true
        view.displayMode = .singlePageContinuous
        view.displaysPageBreaks = true
        view.backgroundColor = NSColor(
            srgbRed: 0x17 / 255.0,
            green: 0x1D / 255.0,
            blue: 0x21 / 255.0,
            alpha: 1.0
        )
        controller.pdfView = view
        loadIfNeeded(view: view, coordinator: context.coordinator)
        return view
    }

    func updateNSView(_ nsView: PDFView, context: Context) {
        controller.pdfView = nsView
        loadIfNeeded(view: nsView, coordinator: context.coordinator)
    }

    private func loadIfNeeded(view: PDFView, coordinator: Coordinator) {
        guard coordinator.loadedURL != url else { return }
        coordinator.loadedURL = url
        view.document = PDFDocument(url: url)
        view.autoScales = true
    }
}
