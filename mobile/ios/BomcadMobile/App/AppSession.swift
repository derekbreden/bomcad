import Foundation
import Observation
import SwiftUI
import WebKit
import BomcadMobileCore

/// Single-source-of-truth session state for the connected Bomcad server.
///
/// Guarantees:
/// - Zero hardcoded accounts, demo servers, or persisted passwords.
/// - Isolated `WKWebsiteDataStore.nonPersistent()` per connection; wiped completely on disconnect/sign-out.
/// - Strict configured-server origin confinement across both native API requests and `WKWebView`.
/// - Preserves server-enforced company permissions and active project/workspace/company context.
@MainActor
@Observable
final class AppSession {
    // MARK: - Connection & Saved Non-Secret Profiles

    private let profileStore: ServerProfileStore
    private(set) var savedProfiles: [ServerProfile] = []
    private(set) var activeProfile: ServerProfile?
    private(set) var activeServer: ValidatedServerURL?

    private(set) var isConnecting = false
    private(set) var connectionError: String?
    private(set) var requiresServerSignIn = false

    // MARK: - Display Preferences (non-secret UI preferences)

    var appearance: AppAppearanceMode = .system {
        didSet {
            webController?.applyDisplay(appearance: appearance, density: density)
            focused3DController?.applyDisplay(appearance: appearance, density: density)
        }
    }

    var density: AppDensityMode = .comfortable {
        didSet {
            webController?.applyDisplay(appearance: appearance, density: density)
        }
    }

    // MARK: - Single-Hierarchy Navigation & Area Context

    var destination: BomcadDestination = .engineering(EngineeringLocation(section: .parts))
    var useWebFallbackForEngineering = false

    // Preserved Engineering project context
    private(set) var engineeringManifest: EngineeringManifest?
    private(set) var isLoadingEngineering = false
    private(set) var engineeringError: BomcadAPIError?
    var selectedPartID: String?
    var selectedPartMode: EngineeringPartMode = .threeD
    var selectedPrintLayer: Int = 1
    var selectedFitA: String?
    var selectedFitB: String?
    var materialsBuildQuantity: Int = 1
    private(set) var deepLinkNavigationNonce: Int = 0

    // Engineering Agent Revision Requests (in-memory only; operator role is never forged silently)
    private(set) var confirmedRevisionOperatorRole: RevisionOperatorRole?
    private(set) var partRevisionQueue: EngineeringRevisionQueue?
    private(set) var isLoadingRevisions = false
    private(set) var isMutatingRevision = false
    private(set) var revisionsError: BomcadAPIError?

    // Preserved Operations workspace context
    private(set) var health: ServerHealth?
    var selectedOperationsRoute: OperationsRoute = .overview
    var selectedEntityFilter: String = ""

    // Preserved Books company context
    private(set) var booksVaults: [BooksVaultEntry] = []
    private(set) var booksProbeSucceeded = false
    private(set) var isLoadingBooksVaults = false
    private(set) var booksError: BomcadAPIError?
    var selectedBooksSection: BooksSection = .review
    var selectedBooksVaultSlug: String?

    // MARK: - WebKit & Native Exports

    private(set) var apiClient: BomcadAPIClient?
    private(set) var webDataStore: WKWebsiteDataStore?
    private(set) var webController: BomcadWebViewController?
    private(set) var focused3DController: BomcadWebViewController?

    private var exportVault: SessionExportVault?
    private(set) var exportedFiles: [ExportedFileItem] = []
    var activeToastMessage: String?
    var isPresentingExportsSheet = false
    var isPresentingReceiptSheet = false
    var isPresentingConnectionSheet = false

    private var syncingFromWebBridge = false

    init(profileStore: ServerProfileStore = ServerProfileStore()) {
        self.profileStore = profileStore
        self.savedProfiles = profileStore.loadProfiles()
    }

    var isConnected: Bool {
        activeServer != nil && apiClient != nil && webController != nil
    }

    var activeArea: WorkArea {
        destination.area
    }

    var areaCapabilities: AreaCapabilities {
        AreaCapabilities.evaluate(
            health: health,
            engineeringLoaded: engineeringManifest != nil,
            engineeringError: engineeringError,
            booksLoaded: booksProbeSucceeded,
            booksError: booksError,
            requiresServerSignIn: requiresServerSignIn
        )
    }

    var availableAreas: [WorkArea] {
        areaCapabilities.visibleAreas
    }

    var canSwitchArea: Bool {
        areaCapabilities.canSwitchArea
    }

    func isAreaAvailable(_ area: WorkArea) -> Bool {
        areaCapabilities.isAvailable(area)
    }

    var canSwitchBooksCompany: Bool {
        AreaCapabilities.canSwitchBooksCompany(vaultCount: booksVaults.count)
    }

    var canFilterOperationsCompanies: Bool {
        AreaCapabilities.canSwitchOperationsCompany(companyCount: health?.companies.count ?? 0)
    }

    var currentShareURL: URL? {
        guard let activeServer else { return nil }
        return DeepLinkRouter.shareURL(for: canonicalCurrentDestination(), on: activeServer)
    }

    var selectedPart: EngineeringPart? {
        engineeringManifest?.preferredPart(requestedID: selectedPartID)
    }

    var selectedBooksVault: BooksVaultEntry? {
        guard let slug = selectedBooksVaultSlug else { return booksVaults.first }
        return booksVaults.first(where: { $0.slug == slug })
    }

    func contextTitle(for area: WorkArea) -> String {
        switch area {
        case .engineering:
            if let project = engineeringManifest?.project, !project.isEmpty {
                return project
            }
            return health?.displayWorkspaceName ?? area.fallbackSubtitle
        case .operations:
            return health?.displayWorkspaceName ?? area.fallbackSubtitle
        case .books:
            return selectedBooksVault?.displayName ?? (booksVaults.isEmpty ? "No company selected" : "Choose a company")
        }
    }

    func contextSubtitle(for area: WorkArea) -> String {
        switch area {
        case .engineering:
            if let count = engineeringManifest?.parts.count {
                return "\(count) \(count == 1 ? "part" : "parts")"
            }
            if engineeringError?.isPermissionDenied == true {
                return "Restricted access"
            }
            return "Project folder"
        case .operations:
            if let health {
                let status = health.isHealthy ? "Connected" : health.status
                if !selectedEntityFilter.isEmpty {
                    return "\(status) · \(selectedEntityFilter)"
                }
                return status
            }
            return "Workspace"
        case .books:
            if let vault = selectedBooksVault {
                return vault.detailSubtitle
            }
            if booksError?.isPermissionDenied == true {
                return "Restricted access"
            }
            return "\(booksVaults.count) \(booksVaults.count == 1 ? "company" : "companies")"
        }
    }

    // MARK: - Connection Lifecycle

    func connect(rawURL: String, label: String) async {
        connectionError = nil
        let validated: ValidatedServerURL
        do {
            validated = try ServerURLPolicy.validate(rawURL)
        } catch {
            connectionError = error.localizedDescription
            return
        }

        let profile = ServerProfile(
            label: label,
            validatedURL: validated,
            lastConnectedAt: Date()
        )
        await connect(profile: profile)
    }

    func connect(profile: ServerProfile) async {
        connectionError = nil
        isConnecting = true
        defer { isConnecting = false }

        let validated: ValidatedServerURL
        do {
            validated = try profile.validatedURL()
        } catch {
            connectionError = error.localizedDescription
            return
        }

        // Tear down any previous server's isolated web store, exports, and company/project state first.
        resetActiveSessionState()

        let dataStore = WKWebsiteDataStore.nonPersistent()
        let vault = SessionExportVault()
        let client = BomcadAPIClient(server: validated) { server in
            await Self.readScopedCookies(from: dataStore, matching: server)
        }

        // Probe `/api/health` before activating.
        // If a trusted HTTPS gateway responds 401/HTML login page, still allow connecting so the user
        // can complete sign-in directly on their configured server inside the non-persistent web view.
        var initialHealth: ServerHealth?
        var signInNeeded = false

        do {
            initialHealth = try await client.fetchHealth()
        } catch let apiError as BomcadAPIError {
            if apiError.requiresSignIn {
                signInNeeded = true
            } else {
                connectionError = apiError.localizedDescription
                vault.clearAll()
                return
            }
        } catch {
            connectionError = error.localizedDescription
            vault.clearAll()
            return
        }

        let updatedProfile = ServerProfile(
            id: profile.id,
            label: profile.label,
            validatedURL: validated,
            lastConnectedAt: Date()
        )
        if let updatedList = try? profileStore.upsert(updatedProfile) {
            savedProfiles = updatedList
        }

        let controller = makeWebController(
            server: validated,
            dataStore: dataStore,
            exportVault: vault,
            focused3DViewport: false
        )

        self.activeProfile = updatedProfile
        self.activeServer = validated
        self.webDataStore = dataStore
        self.exportVault = vault
        self.apiClient = client
        self.webController = controller
        self.health = initialHealth
        self.requiresServerSignIn = signInNeeded

        if signInNeeded {
            // Bring user straight to the server view to complete server-side authentication.
            self.destination = .operations(.overview)
        } else {
            self.destination = .engineering(EngineeringLocation(section: .parts))
            await refreshAllContext()
        }
    }

    func deleteSavedProfile(_ profile: ServerProfile) {
        savedProfiles = profileStore.remove(id: profile.id)
    }

    /// Clears non-persistent cookies/storage, temporary exported files, and all in-memory
    /// project/workspace/company context while returning to the Server Connection screen.
    func disconnect() {
        resetActiveSessionState()
        connectionError = nil
    }

    /// Wipes the active server's non-persistent web session and reloads cleanly without leaving the server.
    func clearSessionAndReauthenticate() async {
        guard let profile = activeProfile else { return }
        await connect(profile: profile)
    }

    // MARK: - Context Refresh

    func refreshAllContext() async {
        await withTaskGroup(of: Void.self) { group in
            group.addTask { await self.refreshHealth() }
            group.addTask { await self.refreshEngineering() }
            group.addTask { await self.refreshBooksVaults() }
        }
        reconcileActiveAreaWithCapabilities()
    }

    func refreshHealth() async {
        guard let apiClient else { return }
        do {
            let latest = try await apiClient.fetchHealth()
            health = latest
            requiresServerSignIn = false
            // Reset entity filter if the server no longer lists it.
            if !selectedEntityFilter.isEmpty,
               !latest.companies.contains(where: { $0.code == selectedEntityFilter })
            {
                selectedEntityFilter = ""
                webController?.selectEntityFilter("")
            }
            reconcileActiveAreaWithCapabilities()
        } catch let error as BomcadAPIError {
            if error.requiresSignIn {
                requiresServerSignIn = true
                reconcileActiveAreaWithCapabilities()
            }
        } catch {}
    }

    func refreshEngineering() async {
        guard let apiClient else { return }
        isLoadingEngineering = true
        defer { isLoadingEngineering = false }

        do {
            let manifest = try await apiClient.fetchEngineeringManifest()
            engineeringManifest = manifest
            engineeringError = nil
            requiresServerSignIn = false

            // Keep previously selected part if still present; otherwise select the preferred root/model.
            if let current = selectedPartID, manifest.part(id: current) != nil {
                selectedPartID = current
            } else {
                selectedPartID = manifest.preferredPart()?.id
            }

            if case .engineering(var loc) = destination, loc.partID == nil {
                loc.partID = selectedPartID
                destination = .engineering(loc)
            }
        } catch let error as BomcadAPIError {
            engineeringError = error
            if error.isPermissionDenied || error.isNotFound {
                engineeringManifest = nil
            }
            if error.requiresSignIn {
                requiresServerSignIn = true
            }
        } catch {
            engineeringError = .networkFailure(error.localizedDescription)
        }
        reconcileActiveAreaWithCapabilities()
    }

    func refreshBooksVaults() async {
        guard let apiClient else { return }
        isLoadingBooksVaults = true
        defer { isLoadingBooksVaults = false }

        do {
            let list = try await apiClient.fetchBooksVaults()
            booksVaults = list.vaults
            booksProbeSucceeded = true
            booksError = nil
            if let current = selectedBooksVaultSlug,
               list.vaults.contains(where: { $0.slug == current })
            {
                selectedBooksVaultSlug = current
            } else {
                selectedBooksVaultSlug = list.vaults.first?.slug
            }
            if let slug = selectedBooksVaultSlug {
                webController?.selectBooksVault(slug)
            }
        } catch let error as BomcadAPIError {
            booksError = error
            if error.isPermissionDenied || error.isNotFound {
                booksProbeSucceeded = false
                booksVaults = []
                selectedBooksVaultSlug = nil
            }
            if error.requiresSignIn {
                requiresServerSignIn = true
            }
        } catch {
            booksError = .networkFailure(error.localizedDescription)
        }
        reconcileActiveAreaWithCapabilities()
    }

    // MARK: - Engineering Revision Requests

    /// Explicitly confirms or clears the in-session `X-Bomcad-Role` header for header-mode servers.
    /// Never called automatically and never persisted across sessions.
    func confirmRevisionOperatorRole(_ role: RevisionOperatorRole?) {
        confirmedRevisionOperatorRole = role
        revisionsError = nil
    }

    func loadRevisions(for partID: String) async {
        guard let apiClient else { return }
        isLoadingRevisions = true
        revisionsError = nil
        defer { isLoadingRevisions = false }

        do {
            let queue = try await apiClient.fetchEngineeringRevisions(
                part: partID,
                operatorRole: confirmedRevisionOperatorRole
            )
            partRevisionQueue = queue
            revisionsError = nil
            requiresServerSignIn = false
        } catch let error as BomcadAPIError {
            revisionsError = error
            if error.requiresSignIn {
                requiresServerSignIn = true
            }
        } catch {
            revisionsError = .networkFailure(error.localizedDescription)
        }
    }

    @discardableResult
    func performRevisionAction(_ action: EngineeringRevisionActionRequest) async throws -> EngineeringRevisionMutation {
        guard let apiClient else {
            throw BomcadAPIError.networkFailure("Not connected to a Bomcad server.")
        }
        isMutatingRevision = true
        revisionsError = nil
        defer { isMutatingRevision = false }

        do {
            let mutation = try await apiClient.postEngineeringRevision(
                action,
                operatorRole: confirmedRevisionOperatorRole
            )
            partRevisionQueue = mutation.asQueue
            revisionsError = nil
            switch mutation.action.lowercased() {
            case "request", "create":
                showToast("Revision request submitted.")
            case "correct", "update":
                showToast("Revision request updated.")
            case "approve":
                showToast("Approval recorded in .bomcad/ only.")
            case "reject":
                showToast("Proposal rejected.")
            case "withdraw":
                showToast("Revision request withdrawn.")
            default:
                showToast("Revision queue updated.")
            }
            return mutation
        } catch let error as BomcadAPIError {
            revisionsError = error
            if error.requiresSignIn {
                requiresServerSignIn = true
            }
            throw error
        } catch {
            let wrapped = BomcadAPIError.networkFailure(error.localizedDescription)
            revisionsError = wrapped
            throw wrapped
        }
    }

    func reconcileActiveAreaWithCapabilities() {
        let caps = areaCapabilities
        guard !caps.isAvailable(activeArea) else { return }
        let target = caps.resolvedArea(preferring: activeArea)
        guard target != activeArea else { return }
        switch target {
        case .engineering:
            let loc = EngineeringLocation(
                section: .parts,
                partID: selectedPartID,
                mode: selectedPartMode,
                layer: selectedPrintLayer,
                fitA: selectedFitA,
                fitB: selectedFitB
            )
            destination = .engineering(loc)
        case .operations:
            destination = .operations(selectedOperationsRoute)
            webController?.selectEntityFilter(selectedEntityFilter)
        case .books:
            destination = .books(selectedBooksSection)
            if let slug = selectedBooksVaultSlug {
                webController?.selectBooksVault(slug)
            }
        }
    }

    func applyCapabilitySnapshot(
        health: ServerHealth?,
        engineeringManifest: EngineeringManifest? = nil,
        engineeringError: BomcadAPIError? = nil,
        booksVaults: [BooksVaultEntry] = [],
        booksProbeSucceeded: Bool = false,
        booksError: BomcadAPIError? = nil,
        requiresServerSignIn: Bool = false
    ) {
        self.health = health
        self.engineeringManifest = engineeringManifest
        self.engineeringError = engineeringError
        self.booksVaults = booksVaults
        self.booksProbeSucceeded = booksProbeSucceeded
        self.booksError = booksError
        self.requiresServerSignIn = requiresServerSignIn
        if let current = selectedBooksVaultSlug,
           booksVaults.contains(where: { $0.slug == current })
        {
            self.selectedBooksVaultSlug = current
        } else {
            self.selectedBooksVaultSlug = booksVaults.first?.slug
        }
        reconcileActiveAreaWithCapabilities()
    }

    // MARK: - Single-Hierarchy Navigation

    func switchArea(_ area: WorkArea) {
        let resolved = areaCapabilities.resolvedArea(preferring: area)
        switch resolved {
        case .engineering:
            let section: EngineeringSection = {
                if case .engineering(let loc) = destination { return loc.section }
                return .parts
            }()
            openEngineering(section: section)
        case .operations:
            openOperations(selectedOperationsRoute)
        case .books:
            openBooks(selectedBooksSection)
        }
    }

    func openEngineering(
        section: EngineeringSection,
        partID: String? = nil,
        mode: EngineeringPartMode? = nil,
        layer: Int? = nil,
        fitA: String? = nil,
        fitB: String? = nil,
        preferWebFallback: Bool = false
    ) {
        if let partID, !partID.isEmpty {
            selectedPartID = partID
        }
        if let mode {
            selectedPartMode = mode
        }
        if let layer {
            selectedPrintLayer = max(1, layer)
        }
        if let fitA {
            selectedFitA = fitA
        }
        if let fitB {
            selectedFitB = fitB
        }
        useWebFallbackForEngineering = preferWebFallback

        let loc = EngineeringLocation(
            section: section,
            partID: selectedPartID,
            mode: selectedPartMode,
            layer: selectedPrintLayer,
            fitA: selectedFitA,
            fitB: selectedFitB
        )
        destination = .engineering(loc)
    }

    func openOperations(_ route: OperationsRoute) {
        selectedOperationsRoute = route
        destination = .operations(route)
        webController?.selectEntityFilter(selectedEntityFilter)
    }

    func openBooks(_ section: BooksSection) {
        selectedBooksSection = section
        destination = .books(section)
        if let slug = selectedBooksVaultSlug {
            webController?.selectBooksVault(slug)
        }
    }

    func selectBooksCompany(slug: String) {
        guard booksVaults.contains(where: { $0.slug == slug }) else { return }
        selectedBooksVaultSlug = slug
        webController?.selectBooksVault(slug)
    }

    func selectOperationsEntityFilter(_ code: String) {
        selectedEntityFilter = code
        webController?.selectEntityFilter(code)
    }

    func handleIncomingURL(_ url: URL) {
        guard let dest = DeepLinkRouter.parseIncomingURL(url, configuredServer: activeServer) else {
            return
        }
        applyDeepLinkDestination(dest)
    }

    func applyDeepLinkDestination(_ dest: BomcadDestination) {
        switch dest {
        case .engineering(let loc):
            openEngineering(
                section: loc.section,
                partID: loc.partID,
                mode: loc.mode,
                layer: loc.layer,
                fitA: loc.fitA,
                fitB: loc.fitB,
                preferWebFallback: false
            )
            if loc.section == .parts, loc.partID != nil {
                deepLinkNavigationNonce += 1
            }
        case .operations(let route):
            openOperations(route)
        case .books(let section):
            // Preserves security invariant: URLs never silently override the active private company vault.
            openBooks(section)
        }
    }

    func canonicalCurrentDestination() -> BomcadDestination {
        switch destination {
        case .engineering(var loc):
            loc.partID = selectedPartID ?? loc.partID
            loc.mode = selectedPartMode
            loc.layer = selectedPrintLayer
            loc.fitA = selectedFitA
            loc.fitB = selectedFitB
            return .engineering(loc)
        case .operations(let route):
            return .operations(route)
        case .books(let section):
            return .books(section)
        }
    }

    // MARK: - Focused 3D Viewport Controller

    func ensureFocused3DController() -> BomcadWebViewController? {
        if let existing = focused3DController {
            return existing
        }
        guard let activeServer, let webDataStore, let exportVault else { return nil }
        let controller = makeWebController(
            server: activeServer,
            dataStore: webDataStore,
            exportVault: exportVault,
            focused3DViewport: true
        )
        focused3DController = controller
        return controller
    }

    // MARK: - Device Capabilities (Exports & Books Receipt Attachment)

    func downloadEngineeringModel(partID: String) async {
        guard let apiClient, let exportVault else { return }
        do {
            let file = try await apiClient.downloadEngineeringModel(part: partID)
            let stored = try exportVault.store(
                data: file.data,
                suggestedFilename: file.filename,
                mimeType: file.mimeType
            )
            recordExport(stored)
        } catch {
            showToast("Model download failed: \(error.localizedDescription)")
        }
    }

    func exportMaterialsCSV(plan: EngineeringMaterialsPlan) {
        guard let exportVault else { return }
        let project = engineeringManifest?.project ?? health?.displayWorkspaceName ?? "Bomcad"
        let csv = MaterialsCSVExporter.csvData(for: plan, projectName: project)
        let filename = MaterialsCSVExporter.suggestedFilename(for: plan)
        do {
            let stored = try exportVault.store(
                data: csv,
                suggestedFilename: filename,
                mimeType: "text/csv"
            )
            recordExport(stored)
        } catch {
            showToast("CSV export failed: \(error.localizedDescription)")
        }
    }

    func uploadBooksReceipt(_ request: BooksReceiptIngestRequest) async throws -> BooksReceiptRecord {
        guard let apiClient else {
            throw BomcadAPIError.networkFailure("Not connected to a Bomcad server.")
        }
        let record = try await apiClient.ingestReceipt(request)
        showToast("Receipt \(record.receiptID) attached to Books.")
        if activeArea == .books {
            webController?.reload()
        }
        return record
    }

    func removeExport(_ item: ExportedFileItem) {
        exportVault?.removeItem(item)
        exportedFiles.removeAll { $0.id == item.id }
    }

    func clearExports() {
        exportVault?.clearAll()
        exportedFiles.removeAll()
        exportVault = SessionExportVault()
    }

    func showToast(_ message: String) {
        activeToastMessage = message
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(3.5))
            if self?.activeToastMessage == message {
                self?.activeToastMessage = nil
            }
        }
    }

    // MARK: - Internal Helpers

    private func makeWebController(
        server: ValidatedServerURL,
        dataStore: WKWebsiteDataStore,
        exportVault: SessionExportVault,
        focused3DViewport: Bool
    ) -> BomcadWebViewController {
        let controller = BomcadWebViewController(
            server: server,
            dataStore: dataStore,
            exportVault: exportVault,
            appearance: appearance,
            density: density,
            focused3DViewport: focused3DViewport
        )
        controller.onExportStored = { [weak self] item in
            self?.recordExport(item)
        }
        controller.onExportFailed = { [weak self] reason in
            self?.showToast(reason)
        }
        controller.onSessionCookiesPossiblyUpdated = { [weak self] in
            guard let self, self.requiresServerSignIn else { return }
            Task { await self.refreshAllContext() }
        }
        if !focused3DViewport {
            controller.onBridgeMessage = { [weak self] message in
                self?.handleBridgeMessage(message)
            }
        }
        return controller
    }

    private func handleBridgeMessage(_ message: WebBridgeIncomingMessage) {
        guard !syncingFromWebBridge else { return }
        syncingFromWebBridge = true
        defer { syncingFromWebBridge = false }

        switch message {
        case .bridgeReady:
            if let slug = selectedBooksVaultSlug {
                webController?.selectBooksVault(slug)
            }
            if !selectedEntityFilter.isEmpty {
                webController?.selectEntityFilter(selectedEntityFilter)
            }

        case .routeChanged(let hash, _):
            let parsed = DeepLinkRouter.parseHash(hash)
            switch parsed {
            case .engineering(let loc):
                if let p = loc.partID { selectedPartID = p }
                selectedPartMode = loc.mode
                selectedPrintLayer = loc.layer
                if let a = loc.fitA { selectedFitA = a }
                if let b = loc.fitB { selectedFitB = b }
                // Keep web fallback open if user explicitly navigated inside Engineering web views.
                destination = .engineering(loc)
            case .operations(let route):
                selectedOperationsRoute = route
                destination = .operations(route)
                if !selectedEntityFilter.isEmpty {
                    webController?.selectEntityFilter(selectedEntityFilter)
                }
            case .books(let section):
                selectedBooksSection = section
                destination = .books(section)
                if let slug = selectedBooksVaultSlug {
                    webController?.selectBooksVault(slug)
                } else if booksVaults.isEmpty {
                    Task { await refreshBooksVaults() }
                }
            }

        case .booksVaultChanged(let vaultSlug, _):
            if !vaultSlug.isEmpty {
                selectedBooksVaultSlug = vaultSlug
                if !booksVaults.contains(where: { $0.slug == vaultSlug }) {
                    Task { await refreshBooksVaults() }
                }
            }

        case .entityFilterChanged(let companyCode):
            selectedEntityFilter = companyCode

        case .openEngineeringPart(let partID, let section, let mode):
            openEngineering(section: section, partID: partID, mode: mode, preferWebFallback: false)

        case .blobDownload, .blobDownloadRejected:
            break
        }
    }

    private func recordExport(_ item: ExportedFileItem) {
        exportedFiles.insert(item, at: 0)
        showToast("Saved \(item.filename) to Exports.")
        isPresentingExportsSheet = true
    }

    private func resetActiveSessionState() {
        webController?.tearDown()
        focused3DController?.tearDown()
        webController = nil
        focused3DController = nil
        webDataStore = nil
        apiClient = nil

        exportVault?.clearAll()
        exportVault = nil
        exportedFiles.removeAll()

        activeProfile = nil
        activeServer = nil
        requiresServerSignIn = false
        health = nil

        engineeringManifest = nil
        engineeringError = nil
        selectedPartID = nil
        selectedPartMode = .threeD
        selectedPrintLayer = 1
        selectedFitA = nil
        selectedFitB = nil
        materialsBuildQuantity = 1
        useWebFallbackForEngineering = false

        confirmedRevisionOperatorRole = nil
        partRevisionQueue = nil
        isLoadingRevisions = false
        isMutatingRevision = false
        revisionsError = nil

        selectedOperationsRoute = .overview
        selectedEntityFilter = ""

        booksVaults = []
        booksProbeSucceeded = false
        booksError = nil
        selectedBooksSection = .review
        selectedBooksVaultSlug = nil

        destination = .engineering(EngineeringLocation(section: .parts))
        isPresentingExportsSheet = false
        isPresentingReceiptSheet = false
        isPresentingConnectionSheet = false
    }

    private static func readScopedCookies(
        from dataStore: WKWebsiteDataStore,
        matching server: ValidatedServerURL
    ) async -> [HTTPCookie] {
        let all = await dataStore.httpCookieStore.allCookies()
        let host = server.origin.host.lowercased()
        let isHTTPS = server.origin.scheme == "https"
        return all.filter { cookie in
            if cookie.isSecure && !isHTTPS { return false }
            let domain = cookie.domain.lowercased()
            if domain.hasPrefix(".") {
                let bare = String(domain.dropFirst())
                return host == bare || host.hasSuffix(domain)
            }
            return host == domain
        }
    }
}
