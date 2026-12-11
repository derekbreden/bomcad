import AppKit
import Foundation
import Observation
import simd

@Observable
@MainActor
public final class AppStore {
    // MARK: - Session & Project State

    private var core: BomcadCoreHandle?
    private var folderWatcher: FolderWatcher?
    private var desiredMcpPort: UInt16 = 0
    private var mcpWasRunning: Bool = false

    public let recentProjects = RecentProjectsStore()

    public var isLoading: Bool = false
    public var loadError: String?
    public var isSampleProject: Bool = true
    public var currentProjectURL: URL?
    public var lastReloadedAt: Date?
    public var liveReloadGeneration: Int = 0

    // MARK: - Domain Data (6 Places)

    public var overview: ProjectOverview = ProjectOverview()
    public var partsResponse: PartsResponse = PartsResponse()
    public var changes: [ChangeEntry] = []
    public var guides: [GuideDocument] = []
    public var plates: [PlateSummary] = []
    public var fits: [FitItem] = []

    public var costDashboard: CostDashboard = CostDashboard()
    public var costFinish: String = ""
    public var costHorizon: Int = 2

    public var buildPlan: BuildPlanResponse = BuildPlanResponse()
    public var buildMaterialId: String = ""
    public var buildQuantity: Int = 1
    public var buildFinish: String = ""

    public var searchQuery: String = ""
    public var searchCategory: String?
    public var searchResponse: SearchResponse = SearchResponse()
    public var checksReport: ChecksReport?

    public var mcpStatus: McpStatus = McpStatus()
    public var mcpActivity: [McpActivityItem] = []

    // MARK: - Navigation & Browser-Style Tabs

    public var activePlace: BomcadPlace?
    public var tabs: [WorkspaceTab] = []
    public var activeTabId: UUID?

    public var selectedMaterialId: String?
    public var selectedSolidName: String?
    public var lastPickResult: PickRayResult?
    public var lastComputedFit: ComputedFitResult?
    public var lastSectionResult: SectionResult?
    public var pendingPrintLayer: Int?
    public var isCommandPalettePresented: Bool = false

    // MARK: - Toast Notification Queue

    public var toastMessage: String?
    private var toastQueue: [String] = []
    private var toastTask: Task<Void, Never>?

    // MARK: - GPU Buffer Caches (cleared on reload / project switch)

    private var sceneCache: [String: SceneBuffersBox] = [:]
    private var printCache: [String: PrintBuffersBox] = [:]

    // MARK: - Computed Helpers

    public var parts: [MaterialItem] { partsResponse.materials }

    public var activeTab: WorkspaceTab? {
        guard let activeTabId else { return nil }
        return tabs.first { $0.id == activeTabId }
    }

    public var isHomeSelected: Bool {
        activeTabId == nil && activePlace == nil
    }

    public var defaultModelKey: String? {
        overview.defaultModelKey ?? partsResponse.defaultModelKey ?? overview.modelsList.first?.key
    }

    // MARK: - Initialization

    public init(autoLaunch: Bool = true) {
        guard autoLaunch else { return }
        let launchArgs = Self.parseCommandLineArguments(CommandLine.arguments)
        if let projectPath = launchArgs.projectPath {
            let url = URL(fileURLWithPath: (projectPath as NSString).expandingTildeInPath, isDirectory: true)
            openFolder(url: url)
        } else {
            openSample()
        }

        if let openURLString = launchArgs.openURL, let url = URL(string: openURLString) {
            handleDeepLink(url: url)
        }
    }

    private struct LaunchArguments {
        var projectPath: String?
        var openURL: String?
    }

    private static func parseCommandLineArguments(_ args: [String]) -> LaunchArguments {
        var result = LaunchArguments()
        var index = 1
        while index < args.count {
            let arg = args[index]
            if arg == "--project", index + 1 < args.count {
                result.projectPath = args[index + 1]
                index += 2
                continue
            }
            if arg.hasPrefix("--project=") {
                result.projectPath = String(arg.dropFirst("--project=".count))
                index += 1
                continue
            }
            if arg == "--open", index + 1 < args.count {
                result.openURL = args[index + 1]
                index += 2
                continue
            }
            if arg.hasPrefix("--open=") {
                result.openURL = String(arg.dropFirst("--open=".count))
                index += 1
                continue
            }
            index += 1
        }
        return result
    }

    // MARK: - Project Lifecycle

    public func openSample() {
        isLoading = true
        loadError = nil
        let keepMcpRunning = mcpStatus.running
        let previousPort = mcpStatus.port

        stopFolderWatcher()
        recentProjects.releaseActiveAccess()
        clearCaches()

        do {
            let handle = try BomcadCoreHandle.openSample()
            core = handle
            isSampleProject = true
            currentProjectURL = nil
            tabs.removeAll()
            activeTabId = nil
            activePlace = nil
            selectedMaterialId = nil
            selectedSolidName = nil
            lastPickResult = nil
            lastComputedFit = nil
            lastSectionResult = nil

            hydrateFromCore(preserveSelection: false)
            if keepMcpRunning {
                startMcpServer(port: previousPort, silent: true)
            } else {
                refreshMcpStatus()
            }
        } catch {
            loadError = error.localizedDescription
            showToast(error.localizedDescription)
        }
        isLoading = false
    }

    public func openFolder(url: URL) {
        let standardized = url.standardizedFileURL
        isLoading = true
        loadError = nil
        let keepMcpRunning = mcpStatus.running
        let previousPort = mcpStatus.port

        stopFolderWatcher()
        recentProjects.activateAccess(for: standardized)
        clearCaches()

        do {
            let handle = try BomcadCoreHandle.openFolder(path: standardized.path)
            core = handle
            isSampleProject = false
            currentProjectURL = standardized
            tabs.removeAll()
            activeTabId = nil
            activePlace = nil
            selectedMaterialId = nil
            selectedSolidName = nil
            lastPickResult = nil
            lastComputedFit = nil
            lastSectionResult = nil

            hydrateFromCore(preserveSelection: false)
            recentProjects.recordOpened(url: standardized, displayName: overview.name)
            startFolderWatcher(for: standardized)

            if keepMcpRunning {
                startMcpServer(port: previousPort, silent: true)
            } else {
                refreshMcpStatus()
            }
            showToast("Opened \(overview.name)")
        } catch {
            loadError = error.localizedDescription
            showToast(error.localizedDescription)
        }
        isLoading = false
    }

    public func openFolderPanel() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = false
        panel.prompt = "Open Project"
        panel.message = "Choose a BOMCAD project folder"

        guard panel.runModal() == .OK, let url = panel.url else {
            return
        }
        openFolder(url: url)
    }

    public func openRecentProject(_ entry: RecentProjectEntry) {
        guard let resolvedURL = recentProjects.resolveAndActivate(entry) else {
            recentProjects.remove(path: entry.path)
            showToast("Project folder not found: \(entry.name)")
            return
        }
        openFolder(url: resolvedURL)
    }

    public func reloadCurrentProject(triggeredByWatcher: Bool = false) {
        guard let core else { return }
        isLoading = true
        loadError = nil
        do {
            _ = try core.reload()
            clearCaches()
            hydrateFromCore(preserveSelection: true)
            liveReloadGeneration &+= 1
            lastReloadedAt = Date()
            showToast(triggeredByWatcher ? "Reloaded after file change" : "Project reloaded")
        } catch {
            loadError = error.localizedDescription
            showToast("Reload failed: \(error.localizedDescription)")
        }
        isLoading = false
    }

    private func hydrateFromCore(preserveSelection: Bool) {
        guard let core else { return }

        if let loadedOverview = try? core.getOverview() {
            overview = loadedOverview
        }
        if let loadedParts = try? core.getParts() {
            partsResponse = loadedParts
        }
        if let loadedChanges = try? core.getChanges() {
            changes = loadedChanges
        }
        if let loadedGuides = try? core.getGuides() {
            guides = loadedGuides
        }
        if let loadedPlates = try? core.getPlates() {
            plates = loadedPlates
        }
        if let loadedFits = try? core.getFits() {
            fits = loadedFits
        }

        if !preserveSelection || buildMaterialId.isEmpty {
            buildMaterialId = partsResponse.costRoot
                ?? partsResponse.roots.first
                ?? partsResponse.materials.first?.id
                ?? ""
        }

        refreshCost(finish: costFinish.isEmpty ? nil : costFinish, horizon: costHorizon)
        refreshBuild(
            materialId: buildMaterialId.isEmpty ? nil : buildMaterialId,
            quantity: buildQuantity,
            finish: buildFinish.isEmpty ? nil : buildFinish
        )
        runChecks()
        lastReloadedAt = Date()
    }

    private func clearCaches() {
        sceneCache.removeAll()
        printCache.removeAll()
    }

    private func startFolderWatcher(for url: URL) {
        stopFolderWatcher()
        folderWatcher = FolderWatcher(path: url.path, debounceInterval: 0.5) { [weak self] _ in
            self?.reloadCurrentProject(triggeredByWatcher: true)
        }
    }

    private func stopFolderWatcher() {
        folderWatcher?.stop()
        folderWatcher = nil
    }

    // MARK: - Browser-Style Workspace Tabs & Places

    public func selectPlace(_ place: BomcadPlace?) {
        activePlace = place
        activeTabId = nil
    }

    public func selectTab(id: UUID?) {
        activeTabId = id
    }

    @discardableResult
    public func openTab(_ tab: WorkspaceTab, fromAgent: Bool = false) -> WorkspaceTab {
        let flashId: UUID? = fromAgent ? UUID() : nil

        if let existingIdx = tabs.firstIndex(where: { $0.dedupKey == tab.dedupKey }) {
            var existing = tabs[existingIdx]
            if !tab.title.isEmpty { existing.title = tab.title }
            if let subtitle = tab.subtitle, !subtitle.isEmpty { existing.subtitle = subtitle }
            if let thumb = tab.thumbnailPath, !thumb.isEmpty { existing.thumbnailPath = thumb }
            existing.subMode = tab.subMode
            if let flashId { existing.arrivalFlashId = flashId }
            tabs[existingIdx] = existing
            activeTabId = existing.id

            if let flashId {
                scheduleClearArrivalFlash(tabId: existing.id, flashId: flashId)
                showToast("Agent opened tab: \(existing.title)")
            }
            return existing
        }

        var inserted = tab
        if let flashId { inserted.arrivalFlashId = flashId }
        tabs.append(inserted)
        activeTabId = inserted.id

        if let flashId {
            scheduleClearArrivalFlash(tabId: inserted.id, flashId: flashId)
            showToast("Agent opened tab: \(inserted.title)")
        }
        return inserted
    }

    @discardableResult
    public func openPartTab(
        materialId: String,
        modelKey: String? = nil,
        subMode: PartSubMode = .view3D,
        fromAgent: Bool = false
    ) -> WorkspaceTab {
        let mat = material(id: materialId)
        let resolvedModelKey = modelKey
            ?? mat?.primaryModelKey
            ?? overview.modelsList.first(where: { $0.materialId == materialId })?.key
            ?? defaultModelKey
            ?? ""
        let title = mat?.displayName ?? (materialId.isEmpty ? (overview.modelsList.first(where: { $0.key == resolvedModelKey })?.name ?? overview.name) : materialId)
        let subtitle = mat?.acquisitionLabel ?? (resolvedModelKey.isEmpty ? nil : resolvedModelKey)

        selectedMaterialId = materialId.isEmpty ? mat?.id : materialId

        let tab = WorkspaceTab(
            title: title,
            subtitle: subtitle,
            kind: .part3D(materialId: materialId, modelKey: resolvedModelKey),
            thumbnailPath: mat?.thumbnailPath,
            subMode: subMode
        )
        return openTab(tab, fromAgent: fromAgent)
    }

    @discardableResult
    public func openPrintTab(
        plateId: String,
        materialId: String? = nil,
        fromAgent: Bool = false
    ) -> WorkspaceTab {
        let matchedPlate = plate(id: plateId)
            ?? (materialId.flatMap { plates(forMaterial: $0).first })
        let resolvedId = matchedPlate?.id ?? plateId
        let resolvedMatId = materialId ?? matchedPlate?.material
        let title = matchedPlate?.label ?? (resolvedId.isEmpty ? "Print Plate" : resolvedId)
        let subtitle = matchedPlate?.filament.isEmpty == false ? matchedPlate?.filament : matchedPlate?.scope

        let tab = WorkspaceTab(
            title: title,
            subtitle: subtitle,
            kind: .printPlate(plateId: resolvedId, materialId: resolvedMatId),
            thumbnailPath: matchedPlate?.thumbnailPath,
            subMode: .print
        )
        return openTab(tab, fromAgent: fromAgent)
    }

    @discardableResult
    public func openFitTab(
        fitId: String? = nil,
        modelKey: String? = nil,
        hostSolid: String? = nil,
        mateSolid: String? = nil,
        fromAgent: Bool = false
    ) -> WorkspaceTab {
        let matchedFit = fitId.flatMap { id in fits.first { $0.id == id } }
        let resolvedModelKey = modelKey ?? matchedFit?.modelKey ?? defaultModelKey ?? ""
        let resolvedHost = hostSolid ?? matchedFit?.hostSolid ?? matchedFit?.hostName ?? ""
        let resolvedMate = mateSolid ?? matchedFit?.mateSolid ?? matchedFit?.mateName ?? ""
        let title = matchedFit?.title ?? (resolvedHost.isEmpty ? "Fit Inspection" : "\(resolvedHost) / \(resolvedMate)")
        let subtitle = matchedFit?.motion.capitalized ?? "Fit"

        let tab = WorkspaceTab(
            title: title,
            subtitle: subtitle,
            kind: .fitPair(
                fitId: matchedFit?.id ?? fitId,
                modelKey: resolvedModelKey,
                hostSolid: resolvedHost,
                mateSolid: resolvedMate
            ),
            thumbnailPath: nil,
            subMode: .fit
        )
        return openTab(tab, fromAgent: fromAgent)
    }

    @discardableResult
    public func openChangeTab(changeId: String, fromAgent: Bool = false) -> WorkspaceTab {
        let entry = change(id: changeId)
        let tab = WorkspaceTab(
            title: entry?.title ?? changeId,
            subtitle: entry?.displayDate,
            kind: .change(changeId: changeId),
            thumbnailPath: entry?.views.first?.afterPath,
            subMode: .view3D
        )
        return openTab(tab, fromAgent: fromAgent)
    }

    @discardableResult
    public func openGuideTab(guidePath: String, fromAgent: Bool = false) -> WorkspaceTab {
        let doc = guide(pathOrId: guidePath)
        let resolvedPath = doc?.path ?? guidePath
        let fallbackTitle = (resolvedPath as NSString).lastPathComponent
        let tab = WorkspaceTab(
            title: doc?.title ?? fallbackTitle,
            subtitle: doc?.isDrawing == true ? "Drawing" : "Guide",
            kind: .guide(guidePath: resolvedPath),
            thumbnailPath: doc?.coverPath,
            subMode: doc?.isDrawing == true ? .drawing : .view3D
        )
        return openTab(tab, fromAgent: fromAgent)
    }

    public func updateTabSubMode(id: UUID, subMode: PartSubMode) {
        guard let idx = tabs.firstIndex(where: { $0.id == id }) else { return }
        tabs[idx].subMode = subMode
    }

    public func closeTab(id: UUID) {
        guard let idx = tabs.firstIndex(where: { $0.id == id }) else { return }
        let wasActive = (activeTabId == id)
        tabs.remove(at: idx)
        if wasActive {
            if tabs.isEmpty {
                activeTabId = nil
            } else {
                let nextIdx = min(idx, tabs.count - 1)
                activeTabId = tabs[nextIdx].id
            }
        }
    }

    private func scheduleClearArrivalFlash(tabId: UUID, flashId: UUID) {
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(2.2))
            guard let self,
                  let idx = self.tabs.firstIndex(where: { $0.id == tabId }),
                  self.tabs[idx].arrivalFlashId == flashId else {
                return
            }
            self.tabs[idx].arrivalFlashId = nil
        }
    }

    // MARK: - Deep Links & Universal Links

    public func handleDeepLink(url: URL) {
        guard let action = DeepLinkRouter.parse(url) else {
            return
        }
        applyDeepLinkAction(action, fromAgent: false)
    }

    private func applyDeepLinkAction(_ action: DeepLinkAction, fromAgent: Bool) {
        if let projectPath = action.projectPath, !projectPath.isEmpty {
            let expanded = (projectPath as NSString).expandingTildeInPath
            if currentProjectURL?.path != expanded {
                openFolder(url: URL(fileURLWithPath: expanded, isDirectory: true))
            }
        }

        if let layer = action.layer {
            pendingPrintLayer = layer
        }

        if let plateId = action.plate, !plateId.isEmpty {
            openPrintTab(plateId: plateId, materialId: action.part, fromAgent: fromAgent)
            return
        }

        if action.fit != nil || (action.host != nil && action.mate != nil) {
            openFitTab(
                fitId: action.fit,
                modelKey: action.model,
                hostSolid: action.host,
                mateSolid: action.mate,
                fromAgent: fromAgent
            )
            return
        }

        if let changeId = action.change, !changeId.isEmpty {
            openChangeTab(changeId: changeId, fromAgent: fromAgent)
            return
        }

        if let guidePath = action.guide, !guidePath.isEmpty {
            openGuideTab(guidePath: guidePath, fromAgent: fromAgent)
            return
        }

        if action.part != nil || action.model != nil {
            if let pick = action.pick, !pick.isEmpty {
                selectedSolidName = pick
            }
            openPartTab(
                materialId: action.part ?? "",
                modelKey: action.model,
                subMode: action.view ?? .view3D,
                fromAgent: fromAgent
            )
            return
        }

        if let pick = action.pick, !pick.isEmpty {
            searchQuery = pick
            runSearch(query: pick, category: nil)
            isCommandPalettePresented = true
            return
        }

        if let place = action.place {
            selectPlace(place)
        }
    }

    // MARK: - Embedded MCP Server & Agent UI Events

    public func toggleMcpServer(port: UInt16 = 0) {
        if mcpStatus.running {
            stopMcpServer()
        } else {
            startMcpServer(port: port)
        }
    }

    public func startMcpServer(port: UInt16 = 0, silent: Bool = false) {
        guard let core else {
            showToast("Open a project before starting the agent server")
            return
        }
        desiredMcpPort = port
        let boundPort = core.startMcp(port: port) { [weak self] event in
            Task { @MainActor [weak self] in
                self?.handleAgentEvent(event)
            }
        }
        if boundPort == 0 {
            mcpStatus.running = false
            mcpStatus.lastError = "Failed to bind local MCP HTTP server."
            if !silent {
                showToast("Could not start agent server")
            }
            return
        }
        mcpWasRunning = true
        refreshMcpStatus()
        if !mcpStatus.running {
            mcpStatus = McpStatus(
                running: true,
                host: "127.0.0.1",
                port: boundPort,
                tools: mcpStatus.tools,
                recentActivity: mcpActivity
            )
        }
        if !silent {
            showToast("Agent server listening on 127.0.0.1:\(boundPort)")
        }
    }

    public func stopMcpServer() {
        guard let core else { return }
        core.stopMcp()
        mcpWasRunning = false
        refreshMcpStatus()
        mcpStatus.running = false
        showToast("Agent server stopped")
    }

    public func refreshMcpStatus() {
        guard let core else { return }
        if let status = try? core.getMcpStatus() {
            mcpStatus = status
            if !status.recentActivity.isEmpty {
                mcpActivity = status.recentActivity
            }
        }
    }

    public func copyMcpConnectCommand() {
        let cmd = mcpStatus.connectCommand
        guard !cmd.isEmpty else {
            showToast("Start the agent server first")
            return
        }
        ExternalAppLauncher.copyToPasteboard(cmd)
        showToast("Copied connect command")
    }

    public func handleAgentEvent(_ event: AgentUiEvent) {
        let activity = McpActivityItem(
            timestamp: event.timestamp ?? ISO8601DateFormatter().string(from: Date()),
            tool: event.tool ?? (event.kind.isEmpty ? "ui_event" : event.kind),
            summary: event.message ?? event.materialId ?? event.plateId ?? event.fitId ?? event.guidePath ?? event.place ?? event.kind,
            status: "ok"
        )
        mcpActivity.insert(activity, at: 0)
        if mcpActivity.count > 100 {
            mcpActivity = Array(mcpActivity.prefix(100))
        }
        refreshMcpStatus()

        if let linkStr = event.deepLink,
           let url = URL(string: linkStr),
           let action = DeepLinkRouter.parse(url) {
            applyDeepLinkAction(action, fromAgent: true)
            return
        }

        if let layer = event.layer {
            pendingPrintLayer = layer
        }
        if let solid = event.solidName, !solid.isEmpty {
            selectedSolidName = solid
        }

        switch event.kind.lowercased() {
        case "open_part", "open_model", "focus_part":
            let mode = event.subMode.flatMap(PartSubMode.init(queryValue:)) ?? .view3D
            openPartTab(
                materialId: event.materialId ?? "",
                modelKey: event.modelKey,
                subMode: mode,
                fromAgent: true
            )
        case "open_plate", "open_print":
            openPrintTab(
                plateId: event.plateId ?? event.materialId ?? "",
                materialId: event.materialId,
                fromAgent: true
            )
        case "open_fit":
            openFitTab(
                fitId: event.fitId,
                modelKey: event.modelKey,
                hostSolid: event.hostSolid,
                mateSolid: event.mateSolid,
                fromAgent: true
            )
        case "open_change":
            if let changeId = event.changeId {
                openChangeTab(changeId: changeId, fromAgent: true)
            }
        case "open_guide", "open_drawing":
            if let guidePath = event.guidePath {
                openGuideTab(guidePath: guidePath, fromAgent: true)
            }
        case "focus_place", "open_place", "navigate":
            if let placeRaw = event.place, let place = BomcadPlace(deepLinkValue: placeRaw) {
                selectPlace(place)
                showToast("Agent navigated to \(place.title)")
            }
        case "reload", "refresh":
            reloadCurrentProject(triggeredByWatcher: true)
        case "highlight_solid", "select_solid", "pick":
            if let solid = event.solidName {
                selectedSolidName = solid
                showToast("Agent highlighted \(solid)")
            }
        case "toast", "notify":
            if let message = event.message, !message.isEmpty {
                showToast(message)
            }
        default:
            // Fallback routing when an event carries target identifiers without a specific `kind`.
            if let plateId = event.plateId, !plateId.isEmpty {
                openPrintTab(plateId: plateId, materialId: event.materialId, fromAgent: true)
            } else if event.fitId != nil || (event.hostSolid != nil && event.mateSolid != nil) {
                openFitTab(
                    fitId: event.fitId,
                    modelKey: event.modelKey,
                    hostSolid: event.hostSolid,
                    mateSolid: event.mateSolid,
                    fromAgent: true
                )
            } else if let changeId = event.changeId, !changeId.isEmpty {
                openChangeTab(changeId: changeId, fromAgent: true)
            } else if let guidePath = event.guidePath, !guidePath.isEmpty {
                openGuideTab(guidePath: guidePath, fromAgent: true)
            } else if event.materialId != nil || event.modelKey != nil {
                let mode = event.subMode.flatMap(PartSubMode.init(queryValue:)) ?? .view3D
                openPartTab(
                    materialId: event.materialId ?? "",
                    modelKey: event.modelKey,
                    subMode: mode,
                    fromAgent: true
                )
            } else if let placeRaw = event.place, let place = BomcadPlace(deepLinkValue: placeRaw) {
                selectPlace(place)
            } else if let message = event.message, !message.isEmpty {
                showToast(message)
            }
        }
    }

    // MARK: - Domain Queries & Mutations

    @discardableResult
    public func recordStockEvent(_ input: StockEventInput) -> StockEventResult? {
        guard let core else { return nil }
        do {
            let result = try core.recordStockEvent(input)
            if let loadedParts = try? core.getParts() {
                partsResponse = loadedParts
            }
            refreshBuild(
                materialId: buildMaterialId.isEmpty ? nil : buildMaterialId,
                quantity: buildQuantity,
                finish: buildFinish.isEmpty ? nil : buildFinish
            )
            refreshCost(finish: costFinish.isEmpty ? nil : costFinish, horizon: costHorizon)
            showToast(result.summary.isEmpty ? "Stock recorded" : result.summary)
            return result
        } catch {
            showToast("Stock error: \(error.localizedDescription)")
            return nil
        }
    }

    @discardableResult
    public func recordStockEvent(
        kind: String,
        materialId: String? = nil,
        resourceId: String? = nil,
        quantity: Double? = nil,
        finish: String? = nil,
        note: String? = nil
    ) -> StockEventResult? {
        let event = StockEventInput(
            kind: kind,
            resource: resourceId,
            material: materialId,
            finish: finish,
            quantity: quantity,
            note: note
        )
        return recordStockEvent(event)
    }

    public func refreshCost(finish: String? = nil, horizon: Int? = nil) {
        if let finish { costFinish = finish }
        if let horizon { costHorizon = max(1, horizon) }
        guard let core else { return }
        let finishArg = costFinish.isEmpty ? nil : costFinish
        if let dashboard = try? core.getCost(finish: finishArg, horizon: UInt32(clamping: costHorizon)) {
            costDashboard = dashboard
            if costFinish.isEmpty && !dashboard.finish.isEmpty {
                costFinish = dashboard.finish
            }
        }
    }

    public func refreshBuild(materialId: String? = nil, quantity: Int? = nil, finish: String? = nil) {
        if let materialId { buildMaterialId = materialId }
        if let quantity { buildQuantity = max(1, quantity) }
        if let finish { buildFinish = finish }
        guard let core else { return }
        let matArg = buildMaterialId.isEmpty ? nil : buildMaterialId
        let finishArg = buildFinish.isEmpty ? nil : buildFinish
        if let plan = try? core.getBuild(
            materialId: matArg,
            quantity: UInt32(clamping: buildQuantity),
            finish: finishArg
        ) {
            buildPlan = plan
            if buildMaterialId.isEmpty && !plan.materialId.isEmpty {
                buildMaterialId = plan.materialId
            }
            if buildFinish.isEmpty && !plan.finish.isEmpty {
                buildFinish = plan.finish
            }
        }
    }

    public func runSearch(query: String, category: String? = nil, limit: Int = 50) {
        searchQuery = query
        searchCategory = category
        guard let core else {
            searchResponse = SearchResponse(query: query)
            return
        }
        if let response = try? core.search(query: query, category: category, limit: UInt32(clamping: max(1, limit))) {
            searchResponse = response
        } else {
            searchResponse = SearchResponse(query: query)
        }
    }

    public func runChecks() {
        guard let core else { return }
        if let report = try? core.runChecks() {
            checksReport = report
        }
    }

    // MARK: - 3D Scene, Print Playback, Fit & Ray Pick

    public func loadScene(modelKey: String) -> SceneBuffersBox? {
        guard !modelKey.isEmpty else { return nil }
        if let cached = sceneCache[modelKey] {
            return cached
        }
        guard let core, let loaded = core.loadScene(modelKey: modelKey) else {
            return nil
        }
        sceneCache[modelKey] = loaded
        return loaded
    }

    public func loadPrintPlayback(id: String) -> PrintBuffersBox? {
        guard !id.isEmpty else { return nil }
        if let cached = printCache[id] {
            return cached
        }
        guard let core, let loaded = core.loadPrintPlayback(plateOrMaterialId: id) else {
            return nil
        }
        printCache[id] = loaded
        return loaded
    }

    @discardableResult
    public func computeFit(
        modelKey: String,
        solidA: String,
        solidB: String,
        motion: String = "slip"
    ) -> ComputedFitResult? {
        guard let core else { return nil }
        do {
            let result = try core.computeFit(
                modelKey: modelKey,
                solidA: solidA,
                solidB: solidB,
                motion: motion
            )
            lastComputedFit = result
            return result
        } catch {
            showToast("Fit computation failed: \(error.localizedDescription)")
            return nil
        }
    }

    @discardableResult
    public func pickRay(
        modelKey: String,
        origin: SIMD3<Float>,
        dir: SIMD3<Float>
    ) -> PickRayResult? {
        guard let core else { return nil }
        let hit = try? core.pickRay(modelKey: modelKey, origin: origin, direction: dir)
        lastPickResult = hit
        if let hit {
            selectedSolidName = hit.solid
            if let matId = hit.materialId {
                selectedMaterialId = matId
            }
        }
        return hit
    }

    @discardableResult
    public func computeSection(
        modelKey: String,
        normal: SIMD3<Float>,
        offsetMm: Float
    ) -> SectionResult? {
        guard let core else { return nil }
        let result = try? core.section(modelKey: modelKey, normal: normal, offsetMm: offsetMm)
        lastSectionResult = result
        return result
    }

    public func renderPNG(modelKey: String, optionsJSON: String? = nil) -> Data? {
        core?.renderPNG(modelKey: modelKey, optionsJSON: optionsJSON)
    }

    // MARK: - External Actions (Slicer, Save Picture, Finder)

    public func openInSlicer(filePath: String) {
        let status = ExternalAppLauncher.openInSlicer(filePath: filePath)
        showToast(status)
    }

    public func savePictureDialog(pngData: Data, suggestedName: String) {
        if ExternalAppLauncher.savePNGDialog(data: pngData, suggestedName: suggestedName) != nil {
            showToast("Picture saved")
        }
    }

    public func revealInFinder(path: String) {
        ExternalAppLauncher.revealInFinder(path: path)
    }

    // MARK: - Lookup Helpers

    public func material(id: String) -> MaterialItem? {
        partsResponse.materials.first { $0.id == id }
    }

    public func plate(id: String) -> PlateSummary? {
        plates.first { $0.id == id }
    }

    public func plates(forMaterial materialId: String) -> [PlateSummary] {
        plates.filter { plate in
            plate.material == materialId || plate.parts.contains(where: { $0.material == materialId })
        }
    }

    public func fits(forMaterial materialId: String) -> [FitItem] {
        fits.filter { $0.hostMaterial == materialId || $0.mateMaterial == materialId }
    }

    public func guides(forMaterial materialId: String) -> [GuideDocument] {
        let docPaths = Set(material(id: materialId)?.documents.map(\.path) ?? [])
        return guides.filter { $0.ownerMaterialId == materialId || docPaths.contains($0.path) }
    }

    public func change(id: String) -> ChangeEntry? {
        changes.first { $0.id == id }
    }

    public func guide(pathOrId: String) -> GuideDocument? {
        guides.first { $0.path == pathOrId || $0.id == pathOrId || $0.absolutePath == pathOrId }
    }

    // MARK: - Toast Notification Queue

    public func showToast(_ message: String) {
        let trimmed = message.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }

        if toastMessage == nil {
            presentToast(trimmed)
        } else if toastMessage != trimmed && toastQueue.last != trimmed {
            toastQueue.append(trimmed)
        }
    }

    public func dismissToast() {
        toastTask?.cancel()
        toastTask = nil
        if let next = toastQueue.first {
            toastQueue.removeFirst()
            presentToast(next)
        } else {
            toastMessage = nil
        }
    }

    private func presentToast(_ message: String) {
        toastTask?.cancel()
        toastMessage = message
        toastTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(3.5))
            guard !Task.isCancelled else { return }
            self?.dismissToast()
        }
    }
}
