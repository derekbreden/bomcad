import Foundation
import Observation
import SwiftUI
import WebKit
import BomcadMobileCore

/// Single-source-of-truth session state for the connected Bomcad server.
///
/// Guarantees:
/// - Zero hardcoded accounts, demo servers, or plaintext persisted tokens (tokens live only in iOS Keychain).
/// - Persistent, per-server/tenant-isolated `WKWebsiteDataStore` (`forIdentifier:` on iOS 17+ with `.default()`
///   fallback) so `web/app/`'s `IndexedDB` offline queue and Service Worker cache survive backgrounding,
///   restarts, and airplane mode.
/// - Explicit user trust confirmation + token auth required for plain-HTTP local/LAN servers
///   (`http://192.168.x.x:3480`, `http://*.local:3480`), alongside `https://` and `https://bomcad.com/remote`
///   E2EE paired relay.
/// - Strict configured-server origin confinement across native API requests, `WKWebView`, and `window.bomcadNative`.
/// - Books and Operations work standalone out of the box without requiring an open CAD project.
@MainActor
@Observable
final class AppSession {
    private static let appearanceDefaultsKey = "com.bomcad.mobile.appearance.v1"
    private static let densityDefaultsKey = "com.bomcad.mobile.density.v1"

    // MARK: - Connection & Saved Non-Secret Profiles

    private let profileStore: ServerProfileStore
    private(set) var savedProfiles: [ServerProfile] = []
    private(set) var activeProfile: ServerProfile?
    private(set) var activeServer: ValidatedServerURL?

    private(set) var isConnecting = false
    private(set) var isOfflineMode = false
    private(set) var connectionError: String?
    private(set) var requiresServerSignIn = false

    // MARK: - 2×2 Display Preferences (`Comfortable | Dense` × `Light | Dark` + System)

    var appearance: AppAppearanceMode {
        didSet {
            UserDefaults.standard.set(appearance.rawValue, forKey: Self.appearanceDefaultsKey)
            webController?.applyDisplay(appearance: appearance, density: density)
            focused3DController?.applyDisplay(appearance: appearance, density: density)
        }
    }

    var density: AppDensityMode {
        didSet {
            UserDefaults.standard.set(density.rawValue, forKey: Self.densityDefaultsKey)
            webController?.applyDisplay(appearance: appearance, density: density)
        }
    }

    // MARK: - Single-Hierarchy Navigation & Area Context

    var destination: BomcadDestination = .operations(.overview)
    var useWebFallbackForEngineering = false

    // Preserved Engineering project context (optional; Books & Operations never require CAD)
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

    // Preserved Operations & `/api/v2/*` tenant context
    private(set) var health: ServerHealth?
    private(set) var v2User: V2AuthMeResponse?
    private(set) var v2Tenants: [V2TenantSummary] = []
    var activeTenantSlug: String?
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

    private var activeBearerToken: String?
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

        let storedAppearance = UserDefaults.standard.string(forKey: Self.appearanceDefaultsKey)
            .flatMap(AppAppearanceMode.init(rawValue:)) ?? .system
        let storedDensity = UserDefaults.standard.string(forKey: Self.densityDefaultsKey)
            .flatMap(AppDensityMode.init(rawValue:)) ?? .comfortable
        self.appearance = storedAppearance
        self.density = storedDensity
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
            requiresServerSignIn: requiresServerSignIn,
            hasAuthorizedTenants: !v2Tenants.isEmpty || isOfflineMode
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
        AreaCapabilities.canSwitchOperationsCompany(companyCount: effectiveCompanies.count)
    }

    var effectiveCompanies: [CompanySummary] {
        if let activeTenant = v2Tenants.first(where: { $0.slug == activeTenantSlug }),
           !activeTenant.companies.isEmpty
        {
            return activeTenant.companies
        }
        return health?.companies ?? []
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

    var lastConnectedProfile: ServerProfile? {
        guard let id = profileStore.loadLastConnectedProfileID() else { return savedProfiles.first }
        return savedProfiles.first(where: { $0.id == id }) ?? savedProfiles.first
    }

    func contextTitle(for area: WorkArea) -> String {
        switch area {
        case .engineering:
            if let project = engineeringManifest?.project, !project.isEmpty {
                return project
            }
            return health?.displayWorkspaceName ?? area.fallbackSubtitle
        case .operations:
            if let tenant = activeTenantSlug, !tenant.isEmpty {
                return tenant
            }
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
            if isOfflineMode {
                return "Offline · Local queue active"
            }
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

    func connect(
        rawURL: String,
        label: String,
        lanTrustConfirmed: Bool = false,
        authToken: String? = nil
    ) async {
        connectionError = nil
        let validated: ValidatedServerURL
        do {
            validated = try ServerURLPolicy.validate(rawURL)
            try ServerURLPolicy.authorizeConnection(
                to: validated,
                lanTrustConfirmed: lanTrustConfirmed,
                bearerToken: authToken
            )
        } catch {
            connectionError = error.localizedDescription
            return
        }

        let existing = savedProfiles.first(where: { $0.baseURLString == validated.baseURL.absoluteString })
        let profile = ServerProfile(
            id: existing?.id ?? UUID(),
            label: label.isEmpty ? (existing?.label ?? "") : label,
            validatedURL: validated,
            lastConnectedAt: existing?.lastConnectedAt,
            lanTrustConfirmed: validated.requiresExplicitLANTrust ? lanTrustConfirmed : true,
            lastTenantSlug: existing?.lastTenantSlug
        )
        await connect(profile: profile, authTokenOverride: authToken, allowOfflineLaunch: false)
    }

    func connect(
        profile: ServerProfile,
        authTokenOverride: String? = nil,
        allowOfflineLaunch: Bool = true
    ) async {
        connectionError = nil
        isConnecting = true
        defer { isConnecting = false }

        let validated: ValidatedServerURL
        let storedToken = KeychainTokenStore.load(forProfileID: profile.id)
        let candidateToken = authTokenOverride?.trimmingCharacters(in: .whitespacesAndNewlines)
        let resolvedToken = (candidateToken?.isEmpty == false) ? candidateToken : storedToken

        do {
            validated = try profile.validatedURL()
            try ServerURLPolicy.authorizeConnection(
                to: validated,
                lanTrustConfirmed: profile.lanTrustConfirmed,
                bearerToken: resolvedToken
            )
        } catch {
            connectionError = error.localizedDescription
            return
        }

        // Tear down in-memory session pointers without destroying the persistent offline WKWebsiteDataStore.
        resetActiveSessionState()

        // Use persistent per-server/tenant WKWebsiteDataStore so IndexedDB offline queues and
        // Service Worker caches survive app restarts, backgrounding, and airplane mode.
        let dataStore = BomcadWebViewController.makePersistentDataStore(
            for: validated,
            tenantSlug: profile.lastTenantSlug
        )
        let vault = SessionExportVault()
        let tokenSnapshot = resolvedToken
        let client = BomcadAPIClient(
            server: validated,
            cookieProvider: { server in
                await Self.readScopedCookies(from: dataStore, matching: server)
            },
            tokenProvider: { _ in
                tokenSnapshot
            }
        )

        var initialHealth: ServerHealth?
        var signInNeeded = false
        var launchedOffline = false

        // E2EE paired relay (`https://bomcad.com/remote`) serves static PWA assets directly inside WKWebView.
        if !validated.isPairedRelay {
            do {
                initialHealth = try await client.fetchHealth()
            } catch let apiError as BomcadAPIError {
                if apiError.requiresSignIn {
                    signInNeeded = true
                } else if case .networkFailure = apiError,
                          allowOfflineLaunch,
                          profile.lastConnectedAt != nil
                {
                    launchedOffline = true
                } else {
                    connectionError = apiError.localizedDescription
                    vault.clearAll()
                    return
                }
            } catch {
                if allowOfflineLaunch, profile.lastConnectedAt != nil {
                    launchedOffline = true
                } else {
                    connectionError = error.localizedDescription
                    vault.clearAll()
                    return
                }
            }
        }

        if let token = resolvedToken, !token.isEmpty {
            KeychainTokenStore.save(token: token, forProfileID: profile.id)
            // If connected to a v2 single-owner loopback server, exchange token for HttpOnly session cookie
            // inside the persistent WKWebsiteDataStore so WKWebView requests authenticate seamlessly.
            if !launchedOffline, initialHealth?.isV2 == true, initialHealth?.loopbackEnabled == true {
                if let (_, cookies) = try? await client.exchangeV2LoopbackToken(token) {
                    for cookie in cookies {
                        await dataStore.httpCookieStore.setCookie(cookie)
                    }
                }
            }
        }

        let updatedProfile = ServerProfile(
            id: profile.id,
            label: profile.label,
            validatedURL: validated,
            lastConnectedAt: launchedOffline ? profile.lastConnectedAt : Date(),
            lanTrustConfirmed: profile.lanTrustConfirmed,
            lastTenantSlug: profile.lastTenantSlug
        )
        if let updatedList = try? profileStore.upsert(updatedProfile) {
            savedProfiles = updatedList
        }
        profileStore.setLastConnectedProfileID(updatedProfile.id)

        let controller = makeWebController(
            server: validated,
            dataStore: dataStore,
            exportVault: vault,
            focused3DViewport: false
        )

        self.activeProfile = updatedProfile
        self.activeServer = validated
        self.activeBearerToken = resolvedToken
        self.webDataStore = dataStore
        self.exportVault = vault
        self.apiClient = client
        self.webController = controller
        self.health = initialHealth
        self.requiresServerSignIn = signInNeeded
        self.isOfflineMode = launchedOffline
        self.activeTenantSlug = updatedProfile.lastTenantSlug

        // Default to Operations so Books & Operations work directly without requiring an open CAD project.
        self.destination = .operations(.overview)

        if launchedOffline {
            showToast("Opened in Offline Mode — queued changes will sync on reconnect.")
        } else if !signInNeeded && !validated.isPairedRelay {
            await refreshAllContext()
        }
    }

    func deleteSavedProfile(_ profile: ServerProfile) {
        KeychainTokenStore.delete(forProfileID: profile.id)
        if let validated = try? profile.validatedURL() {
            let tenant = profile.lastTenantSlug
            Task {
                await BomcadWebViewController.purgePersistentDataStore(for: validated, tenantSlug: tenant)
            }
        }
        savedProfiles = profileStore.remove(id: profile.id)
    }

    /// Leaves the active server while PRESERVING its persistent offline `WKWebsiteDataStore`
    /// (so queued offline field visits, photo receipts, and warehouse scans are never lost).
    func disconnect() {
        resetActiveSessionState()
        connectionError = nil
    }

    /// Explicitly purges the active server's persistent offline cache, IndexedDB, cookies,
    /// and Keychain token, then returns to the Server Connection screen.
    func clearOfflineCacheAndDisconnect() async {
        let serverToPurge = activeServer
        let profileToPurge = activeProfile
        let tenantToPurge = activeTenantSlug ?? profileToPurge?.lastTenantSlug

        resetActiveSessionState()
        connectionError = nil

        if let profileID = profileToPurge?.id {
            KeychainTokenStore.delete(forProfileID: profileID)
        }
        if let serverToPurge {
            await BomcadWebViewController.purgePersistentDataStore(
                for: serverToPurge,
                tenantSlug: tenantToPurge
            )
        }
    }

    func retryReconnectFromOffline() async {
        guard let profile = activeProfile else { return }
        await connect(profile: profile, authTokenOverride: activeBearerToken, allowOfflineLaunch: true)
    }

    // MARK: - Context Refresh

    func refreshAllContext() async {
        await withTaskGroup(of: Void.self) { group in
            group.addTask { await self.refreshHealth() }
            group.addTask { await self.refreshV2TenantsAndIdentity() }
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
            isOfflineMode = false
            requiresServerSignIn = false
            if !selectedEntityFilter.isEmpty,
               !effectiveCompanies.contains(where: { $0.code == selectedEntityFilter })
            {
                selectedEntityFilter = ""
                webController?.selectEntityFilter("")
            }
            reconcileActiveAreaWithCapabilities()
        } catch let error as BomcadAPIError {
            if error.requiresSignIn {
                requiresServerSignIn = true
                reconcileActiveAreaWithCapabilities()
            } else if case .networkFailure = error {
                isOfflineMode = true
            }
        } catch {}
    }

    func refreshV2TenantsAndIdentity() async {
        guard let apiClient else { return }
        if let me = try? await apiClient.fetchV2AuthMe() {
            v2User = me
            requiresServerSignIn = false
        }
        do {
            let list = try await apiClient.fetchV2Tenants()
            v2Tenants = list.tenants
            isOfflineMode = false
            if let current = activeTenantSlug, list.tenants.contains(where: { $0.slug == current }) {
                activeTenantSlug = current
            } else {
                activeTenantSlug = list.tenants.first?.slug
            }

            if let slug = activeTenantSlug, let profile = activeProfile, profile.lastTenantSlug != slug {
                var updated = profile
                updated.lastTenantSlug = slug
                activeProfile = updated
                if let listUpdated = try? profileStore.upsert(updated) {
                    savedProfiles = listUpdated
                }
            }

            // Populate Books vaults from v2 tenants if legacy `/api/books/vaults` didn't return entries.
            if booksVaults.isEmpty && !list.tenants.isEmpty {
                booksVaults = list.tenants.map(\.asBooksVaultEntry)
                booksProbeSucceeded = true
                booksError = nil
                if selectedBooksVaultSlug == nil {
                    selectedBooksVaultSlug = activeTenantSlug ?? booksVaults.first?.slug
                }
                if let slug = selectedBooksVaultSlug {
                    webController?.selectBooksVault(slug)
                }
            }
        } catch let error as BomcadAPIError {
            if error.requiresSignIn {
                requiresServerSignIn = true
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
            // On v2 servers where `/api/books/vaults` returns 404, keep tenant-backed Books vaults alive.
            if error.isNotFound && (health?.isV2 == true || !v2Tenants.isEmpty) {
                if !v2Tenants.isEmpty {
                    booksVaults = v2Tenants.map(\.asBooksVaultEntry)
                    booksProbeSucceeded = true
                    booksError = nil
                    if selectedBooksVaultSlug == nil {
                        selectedBooksVaultSlug = activeTenantSlug ?? booksVaults.first?.slug
                    }
                }
            } else {
                booksError = error
                if error.isPermissionDenied || error.isNotFound {
                    booksProbeSucceeded = false
                    booksVaults = []
                    selectedBooksVaultSlug = nil
                }
                if error.requiresSignIn {
                    requiresServerSignIn = true
                }
            }
        } catch {
            booksError = .networkFailure(error.localizedDescription)
        }
        reconcileActiveAreaWithCapabilities()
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
        requiresServerSignIn: Bool = false,
        v2Tenants: [V2TenantSummary] = []
    ) {
        self.health = health
        self.v2Tenants = v2Tenants
        self.engineeringManifest = engineeringManifest
        self.engineeringError = engineeringError
        self.booksVaults = booksVaults.isEmpty ? v2Tenants.map(\.asBooksVaultEntry) : booksVaults
        self.booksProbeSucceeded = booksProbeSucceeded || !v2Tenants.isEmpty
        self.booksError = booksError
        self.requiresServerSignIn = requiresServerSignIn
        if let current = selectedBooksVaultSlug,
           self.booksVaults.contains(where: { $0.slug == current })
        {
            self.selectedBooksVaultSlug = current
        } else {
            self.selectedBooksVaultSlug = self.booksVaults.first?.slug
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
        if v2Tenants.contains(where: { $0.slug == slug }) {
            activeTenantSlug = slug
        }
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
            // URLs never silently override the active private company vault.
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
        let targetTenant = activeTenantSlug ?? (health?.isV2 == true ? request.vault : nil)
        let record = try await apiClient.ingestReceipt(request, tenantSlug: targetTenant)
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
        activeBearerToken = nil

        exportVault?.clearAll()
        exportVault = nil
        exportedFiles.removeAll()

        activeProfile = nil
        activeServer = nil
        isOfflineMode = false
        requiresServerSignIn = false
        health = nil
        v2User = nil
        v2Tenants = []
        activeTenantSlug = nil

        engineeringManifest = nil
        engineeringError = nil
        selectedPartID = nil
        selectedPartMode = .threeD
        selectedPrintLayer = 1
        selectedFitA = nil
        selectedFitB = nil
        materialsBuildQuantity = 1
        useWebFallbackForEngineering = false

        selectedOperationsRoute = .overview
        selectedEntityFilter = ""

        booksVaults = []
        booksProbeSucceeded = false
        booksError = nil
        selectedBooksSection = .review
        selectedBooksVaultSlug = nil

        destination = .operations(.overview)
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
