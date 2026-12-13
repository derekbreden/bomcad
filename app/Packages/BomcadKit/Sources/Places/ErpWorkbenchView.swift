import AppKit
import Design
import Engine
import Observation
import SwiftUI

/// Re-export shared display controls under Operations names for existing callers.
public typealias ErpDensity = WebAppDensity
public typealias ErpAppearance = WebAppAppearance

/// The twelve destinations in the native Mac Operations sidebar, mapped to `web/app` routes.
public enum ErpSection: String, CaseIterable, Identifiable, Sendable {
    case overview
    case copilotsDocs
    case configurator
    case engineeringChanges
    case planning
    case inventory
    case shopFloor
    case warehouse
    case salesAvailability
    case fieldService
    case journal
    case auditCompliance

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .overview: "Overview"
        case .copilotsDocs: "Approvals"
        case .configurator: "Configurator"
        case .engineeringChanges: "Engineering changes"
        case .planning: "Planning"
        case .inventory: "Inventory"
        case .shopFloor: "Shop floor"
        case .warehouse: "Warehouse"
        case .salesAvailability: "Sales & availability"
        case .fieldService: "Field service"
        case .journal: "Journal"
        case .auditCompliance: "Compliance"
        }
    }

    public var systemImage: String {
        switch self {
        case .overview: "square.grid.2x2"
        case .copilotsDocs: "checklist"
        case .configurator: "cube.transparent"
        case .engineeringChanges: "arrow.triangle.branch"
        case .planning: "calendar"
        case .inventory: "shippingbox"
        case .shopFloor: "gearshape.2"
        case .warehouse: "building.2"
        case .salesAvailability: "cart"
        case .fieldService: "wrench.and.screwdriver"
        case .journal: "book.pages"
        case .auditCompliance: "checkmark.shield"
        }
    }

    public var route: String {
        switch self {
        case .overview: "overview"
        case .copilotsDocs: "approvals"
        case .configurator: "configurator"
        case .engineeringChanges: "eto-ecm"
        case .planning: "mrp"
        case .inventory: "inventory"
        case .shopFloor: "mes"
        case .warehouse: "wms"
        case .salesAvailability: "sales"
        case .fieldService: "field"
        case .journal: "finance"
        case .auditCompliance: "compliance"
        }
    }

    public var groupHeading: String? {
        switch self {
        case .configurator: "Product"
        case .planning: "Production"
        case .salesAvailability: "Commercial"
        case .journal: "Finance"
        default: nil
        }
    }
}

/// Summary of one `/api/v2/tenants` entry shown in the native Operations inspector.
public struct OperationsTenantSummary: Decodable, Hashable, Identifiable, Sendable {
    public let slug: String
    public let companies: [String]
    public let eventCount: Int

    public var id: String { slug }

    enum CodingKeys: String, CodingKey {
        case slug, companies
        case eventCount = "event_count"
    }

    public init(slug: String, companies: [String] = [], eventCount: Int = 0) {
        self.slug = slug
        self.companies = companies
        self.eventCount = eventCount
    }
}

/// Thin native state for the Operations area hosting the unified `web/app` bundle via `/api/v2/*`.
@MainActor
@Observable
public final class ErpWorkbenchModel {
    public static let densityDefaultsKey = "bomcad.erp.density"
    public static let appearanceDefaultsKey = "bomcad.erp.appearance"

    public let workspacePath: String
    @ObservationIgnored public var requests: Requests
    @ObservationIgnored private let userDefaults: UserDefaults

    public var section: ErpSection = .overview
    public var selectedTenantSlug: String?
    public private(set) var tenants: [OperationsTenantSummary] = []
    public private(set) var v2Healthy = false
    public private(set) var statusError: String?
    public var reloadToken = 0

    public struct BrowserLaunchNotice: Identifiable, Equatable, Sendable {
        public let id = UUID()
        public let url: URL
        public let command: String
    }

    public var browserLaunchNotice: BrowserLaunchNotice?

    public var density: ErpDensity {
        didSet { userDefaults.set(density.rawValue, forKey: Self.densityDefaultsKey) }
    }

    public var appearance: ErpAppearance {
        didSet { userDefaults.set(appearance.rawValue, forKey: Self.appearanceDefaultsKey) }
    }

    public var workspaceName: String {
        (workspacePath as NSString).lastPathComponent
    }

    public init(
        workspacePath: String,
        requests: Requests,
        userDefaults: UserDefaults = .standard
    ) {
        self.workspacePath = FolderPath.standard(workspacePath)
        self.requests = requests
        self.userDefaults = userDefaults
        self.density = ErpDensity(rawValue: userDefaults.string(forKey: Self.densityDefaultsKey) ?? "") ?? .comfortable
        self.appearance = ErpAppearance(rawValue: userDefaults.string(forKey: Self.appearanceDefaultsKey) ?? "") ?? .system
    }

    /// Reads `/api/v2/health` and `/api/v2/tenants` through the in-process `v2.request` FFI bridge.
    public func refreshStatus() async {
        struct BridgeReply: Decodable {
            let status: Int
            let body: String
        }
        struct TenantsEnvelope: Decodable {
            struct DataBody: Decodable {
                let tenants: [OperationsTenantSummary]
            }
            let data: DataBody
        }

        statusError = nil
        do {
            let health: BridgeReply = try await requests.call(
                "v2.request",
                [
                    "workspace": .string(workspacePath),
                    "method": .string("GET"),
                    "path": .string("/api/v2/health"),
                ]
            )
            v2Healthy = health.status == 200
            let list: BridgeReply = try await requests.call(
                "v2.request",
                [
                    "workspace": .string(workspacePath),
                    "method": .string("GET"),
                    "path": .string("/api/v2/tenants"),
                    "use_local_owner": .bool(true),
                ]
            )
            if list.status == 200,
               let raw = Data(base64Encoded: list.body),
               let decoded = try? JSONDecoder().decode(TenantsEnvelope.self, from: raw)
            {
                tenants = decoded.data.tenants
                if selectedTenantSlug == nil {
                    selectedTenantSlug = tenants.first?.slug
                }
            }
        } catch {
            v2Healthy = false
            statusError = String(describing: error)
        }
    }

    public func reloadWebApp() {
        reloadToken += 1
        Task { await refreshStatus() }
    }

    public func syncRoute(_ route: String) {
        let clean = route.hasPrefix("/") ? String(route.dropFirst()) : route
        if let target = ErpSection.allCases.first(where: { $0.route == clean || $0.rawValue == clean }) {
            section = target
        }
    }
}

// MARK: - Operations Sidebar & Inspector

public struct OperationsSidebar: View {
    private let model: ErpWorkbenchModel

    public init(model: ErpWorkbenchModel) {
        self.model = model
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 1) {
                ForEach(ErpSection.allCases) { section in
                    if let heading = section.groupHeading {
                        Text(heading)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .padding(.leading, 10)
                            .padding(.top, 12)
                            .padding(.bottom, 3)
                            .accessibilityAddTraits(.isHeader)
                    }
                    SidebarDestination(title: section.title, systemImage: section.systemImage, selected: section == model.section) {
                        model.section = section
                    }
                    .accessibilityIdentifier("operations.\(section.rawValue)")
                }
            }
            .padding(.horizontal, 10)
            .padding(.bottom, 10)
        }
    }
}

public struct OperationsInspector: View {
    private let model: ErpWorkbenchModel

    public init(model: ErpWorkbenchModel) {
        self.model = model
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("Workspace").font(.headline)
                Text((model.workspacePath as NSString).abbreviatingWithTildeInPath)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                Divider()
                LabeledContent("Transport", value: "In-process /api/v2")
                LabeledContent("Status", value: model.v2Healthy ? "Connected" : "Checking…")
                if let error = model.statusError {
                    Text(error)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
                if !model.tenants.isEmpty {
                    Divider()
                    Text("Tenants").font(.headline)
                    ForEach(model.tenants) { tenant in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(tenant.slug).font(.callout.monospaced())
                            if !tenant.companies.isEmpty {
                                Text(tenant.companies.joined(separator: " · "))
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(16)
        }
    }
}

// MARK: - Operations Host View

public struct ErpWorkbenchView: View {
    private let tab: TabModel
    private let showsSidebar: Bool
    private let openWorkspace: (() -> Void)?
    private let onOpenDeepLink: (@MainActor (String) -> Void)?
    @State private var model: ErpWorkbenchModel
    @State private var privateCompany = false
    @Environment(\.requests) private var environmentRequests
    @Environment(\.colorScheme) private var systemColorScheme

    public init(
        tab: TabModel,
        model: ErpWorkbenchModel? = nil,
        showsSidebar: Bool = false,
        openWorkspace: (() -> Void)? = nil,
        onOpenDeepLink: (@MainActor (String) -> Void)? = nil
    ) {
        self.tab = tab
        self.showsSidebar = showsSidebar
        self.openWorkspace = openWorkspace
        self.onOpenDeepLink = onOpenDeepLink
        _model = State(
            initialValue: model ?? ErpWorkbenchModel(
                workspacePath: tab.project.root,
                requests: .engine(tab.engine)
            )
        )
    }

    private var effectiveColorScheme: ColorScheme {
        model.appearance.colorScheme ?? systemColorScheme
    }

    public var body: some View {
        VStack(spacing: 0) {
            headerBar
            Divider()
            WebAppHostView(
                config: WebAppHostConfig(
                    area: .operations,
                    route: model.section.route,
                    workspacePath: model.workspacePath,
                    tenantSlug: model.selectedTenantSlug,
                    linkedProjectRoot: tab.project.root,
                    dark: effectiveColorScheme == .dark,
                    density: model.density
                ),
                requests: environmentRequests ?? model.requests,
                onNavigate: { model.syncRoute($0) },
                onOpenDeepLink: { url in
                    if let onOpenDeepLink {
                        onOpenDeepLink(url)
                    }
                },
                onOpenPart: { partId in
                    tab.show(ViewSpec(view: "3d", name: partId))
                }
            )
            .id("\(model.workspacePath)-\(model.reloadToken)")
        }
        .preferredColorScheme(model.appearance.colorScheme)
        .task {
            model.requests = environmentRequests ?? .engine(tab.engine)
            await model.refreshStatus()
        }
        .alert("Open this company in Books", isPresented: $privateCompany) {
            Button("OK", role: .cancel) {}
        } message: {
            Text("A private company folder cannot be opened as an Operations workspace.")
        }
        .sheet(item: $model.browserLaunchNotice) { notice in
            VStack(alignment: .leading, spacing: 12) {
                Text("Open Operations in Browser").font(.title3.weight(.semibold))
                Text("Start the local server in Terminal, then reopen in your browser:")
                    .foregroundStyle(.secondary)
                Text(notice.command)
                    .font(.callout.monospaced())
                    .textSelection(.enabled)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(.quaternary.opacity(0.4), in: .rect(cornerRadius: 8))
                HStack {
                    CopyButton("Copy Command", text: notice.command)
                    Spacer()
                    Button("Done") { model.browserLaunchNotice = nil }.keyboardShortcut(.cancelAction)
                }
            }
            .padding(20)
            .frame(width: 520)
        }
    }

    private var headerBar: some View {
        HStack(spacing: 10) {
            if showsSidebar {
                Text(model.section.title).font(.title3.weight(.semibold))
            } else {
                Picker("Operations section", selection: $model.section) {
                    ForEach(ErpSection.allCases) { section in
                        Label(section.title, systemImage: section.systemImage).tag(section)
                    }
                }
                .labelsHidden()
                .pickerStyle(.menu)
                .fixedSize()
            }
            Spacer(minLength: 8)
            Button {
                model.reloadWebApp()
            } label: {
                Image(systemName: "arrow.clockwise")
            }
            .help("Reload Operations")
            .accessibilityLabel("Reload Operations")

            Button {
                Task {
                    let outcome = await ErpBrowserLauncher.openWorkbench(
                        workspace: model.workspacePath,
                        section: model.section
                    )
                    switch outcome {
                    case .opened: break
                    case .privateCompany: privateCompany = true
                    case .needsManualLaunch(let url, let command):
                        model.browserLaunchNotice = .init(url: url, command: command)
                    }
                }
            } label: {
                Image(systemName: "safari")
            }
            .help("Open in browser")
            .accessibilityLabel("Open in browser")

            Menu {
                Picker("Density", selection: $model.density) {
                    ForEach(ErpDensity.allCases) { item in Text(item.label).tag(item) }
                }
                Picker("Appearance", selection: $model.appearance) {
                    ForEach(ErpAppearance.allCases) { item in Text(item.label).tag(item) }
                }
                if let openWorkspace {
                    Divider()
                    Button("Open Workspace…", action: openWorkspace)
                }
            } label: {
                Label("Display", systemImage: "slider.horizontal.3")
            }
            .labelStyle(.iconOnly)
            .fixedSize()
            .help("Density and appearance")
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
    }
}
