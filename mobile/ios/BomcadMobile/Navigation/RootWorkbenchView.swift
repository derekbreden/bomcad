import SwiftUI
import BomcadMobileCore

/// Adaptive single-hierarchy workbench for iPad (`NavigationSplitView`) and iPhone (`TabView`).
/// Native iOS owns navigation, area/project/workspace/company hierarchy, Engineering catalog/details,
/// sharing, Files exports, and Books receipt capture, while delegating full ERP/Books/review/3D views
/// to the configured server's origin-locked `WKWebView` without duplicated topbar or sidebar chrome.
struct RootWorkbenchView: View {
    @Environment(AppSession.self) private var session
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass

    @State private var splitVisibility: NavigationSplitViewVisibility = .all
    @State private var phoneEngineeringPath: [String] = []

    var body: some View {
        @Bindable var bindableSession = session

        ZStack(alignment: .bottom) {
            Group {
                if horizontalSizeClass == .regular {
                    tabletSplitWorkbench
                } else {
                    phoneTabbedWorkbench
                }
            }

            if let toast = session.activeToastMessage {
                toastBanner(toast)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
                    .padding(.bottom, horizontalSizeClass == .compact ? 64 : 20)
            }
        }
        .animation(.easeInOut(duration: 0.2), value: session.activeToastMessage)
        .sheet(isPresented: $bindableSession.isPresentingExportsSheet) {
            ExportsInboxSheet()
        }
        .sheet(isPresented: $bindableSession.isPresentingReceiptSheet) {
            ReceiptCaptureSheet()
        }
        .sheet(isPresented: $bindableSession.isPresentingConnectionSheet) {
            ConnectionStatusSheet()
        }
        .onChange(of: session.deepLinkNavigationNonce) { _, _ in
            if horizontalSizeClass == .compact,
               case .engineering(let loc) = session.destination,
               loc.section == .parts,
               let partID = loc.partID,
               !partID.isEmpty
            {
                phoneEngineeringPath = [partID]
            }
        }
    }

    // MARK: - iPad Layout (`NavigationSplitView`)

    @ViewBuilder
    private var tabletSplitWorkbench: some View {
        NavigationSplitView(columnVisibility: $splitVisibility) {
            AreaSidebarView()
                .navigationSplitViewColumnWidth(min: 250, ideal: 280, max: 330)
        } detail: {
            NavigationStack {
                tabletDetailContent
                    .navigationTitle(detailNavigationTitle)
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        sharedToolbarItems(includeBackForward: isShowingPrimaryWebView)
                    }
            }
        }
        .navigationSplitViewStyle(.balanced)
    }

    @ViewBuilder
    private var tabletDetailContent: some View {
        switch session.destination {
        case .engineering(let loc):
            if loc.section == .parts && !session.useWebFallbackForEngineering {
                tabletEngineeringPartsSplit
            } else if loc.section == .materials && !session.useWebFallbackForEngineering {
                EngineeringMaterialsView { partID in
                    session.openEngineering(section: .parts, partID: partID, preferWebFallback: false)
                }
            } else {
                primaryWebStage(hash: session.canonicalCurrentDestination().canonicalHash)
            }

        case .operations(let route):
            primaryWebStage(hash: DeepLinkRouter.hash(for: .operations(route)))

        case .books(let section):
            primaryWebStage(hash: DeepLinkRouter.hash(for: .books(section)))
        }
    }

    @ViewBuilder
    private var tabletEngineeringPartsSplit: some View {
        HStack(spacing: 0) {
            EngineeringPartsListView { part in
                session.openEngineering(section: .parts, partID: part.id, preferWebFallback: false)
            }
            .frame(minWidth: 300, idealWidth: 340, maxWidth: 390)

            Divider()

            Group {
                if let part = session.selectedPart {
                    EngineeringPartDetailView(part: part) { targetID in
                        session.openEngineering(section: .parts, partID: targetID, preferWebFallback: false)
                    }
                    .id(part.id)
                } else {
                    ContentUnavailableView(
                        "Select a Part",
                        systemImage: "cube.transparent",
                        description: Text("Choose a part from the project catalog to inspect its 3D model, print layers, clearance fit, and bill of materials.")
                    )
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    // MARK: - iPhone Layout (Capability-Gated Areas + Native Destination Menus)

    @ViewBuilder
    private var phoneTabbedWorkbench: some View {
        if session.canSwitchArea {
            TabView(selection: Binding(
                get: { session.activeArea },
                set: { session.switchArea($0) }
            )) {
                if session.isAreaAvailable(.engineering) {
                    phoneEngineeringTab
                        .tabItem {
                            Label(WorkArea.engineering.title, systemImage: WorkArea.engineering.systemImage)
                        }
                        .tag(WorkArea.engineering)
                }

                if session.isAreaAvailable(.operations) {
                    phoneOperationsTab
                        .tabItem {
                            Label(WorkArea.operations.title, systemImage: WorkArea.operations.systemImage)
                        }
                        .tag(WorkArea.operations)
                }

                if session.isAreaAvailable(.books) {
                    phoneBooksTab
                        .tabItem {
                            Label(WorkArea.books.title, systemImage: WorkArea.books.systemImage)
                        }
                        .tag(WorkArea.books)
                }
            }
        } else {
            switch session.availableAreas.first ?? .engineering {
            case .engineering:
                phoneEngineeringTab
            case .operations:
                phoneOperationsTab
            case .books:
                phoneBooksTab
            }
        }
    }

    @ViewBuilder
    private var phoneEngineeringTab: some View {
        NavigationStack(path: $phoneEngineeringPath) {
            Group {
                if session.activeArea == .engineering {
                    phoneEngineeringBody
                } else {
                    Color.clear
                }
            }
            .navigationTitle(engineeringSectionTitle)
            .navigationBarTitleDisplayMode(.inline)
            .navigationDestination(for: String.self) { partID in
                if let part = session.engineeringManifest?.part(id: partID) {
                    EngineeringPartDetailView(part: part) { nextID in
                        session.openEngineering(section: .parts, partID: nextID, preferWebFallback: false)
                        phoneEngineeringPath.append(nextID)
                    }
                } else {
                    ContentUnavailableView("Part Unavailable", systemImage: "cube.transparent")
                }
            }
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Menu {
                        Section(session.contextTitle(for: .engineering)) {
                            ForEach(EngineeringSection.allCases) { section in
                                Button {
                                    phoneEngineeringPath.removeAll()
                                    session.openEngineering(section: section, preferWebFallback: false)
                                } label: {
                                    Label(section.title, systemImage: section.systemImage)
                                }
                            }
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: "line.3.horizontal.decrease.circle")
                            Text(engineeringSectionTitle)
                                .font(.subheadline.weight(.semibold))
                        }
                    }
                }
                sharedToolbarItems(includeBackForward: false)
            }
        }
    }

    @ViewBuilder
    private var phoneEngineeringBody: some View {
        switch session.destination {
        case .engineering(let loc) where loc.section == .parts && !session.useWebFallbackForEngineering:
            EngineeringPartsListView { part in
                session.openEngineering(section: .parts, partID: part.id, preferWebFallback: false)
                phoneEngineeringPath.append(part.id)
            }

        case .engineering(let loc) where loc.section == .materials && !session.useWebFallbackForEngineering:
            EngineeringMaterialsView { partID in
                session.openEngineering(section: .parts, partID: partID, preferWebFallback: false)
                phoneEngineeringPath = [partID]
            }

        case .engineering:
            primaryWebStage(hash: session.canonicalCurrentDestination().canonicalHash)

        default:
            EmptyView()
        }
    }

    @ViewBuilder
    private var phoneOperationsTab: some View {
        NavigationStack {
            Group {
                if session.activeArea == .operations {
                    primaryWebStage(hash: DeepLinkRouter.hash(for: .operations(session.selectedOperationsRoute)))
                } else {
                    Color.clear
                }
            }
            .navigationTitle(session.selectedOperationsRoute.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Menu {
                        if session.canFilterOperationsCompanies {
                            Menu("Company Filter: \(session.selectedEntityFilter.isEmpty ? "All" : session.selectedEntityFilter)") {
                                Button("All companies") {
                                    session.selectOperationsEntityFilter("")
                                }
                                ForEach(session.effectiveCompanies) { company in
                                    Button(company.displayLabel) {
                                        session.selectOperationsEntityFilter(company.code)
                                    }
                                }
                            }
                        }

                        ForEach(OperationsSectionGroup.allCases) { group in
                            let routes = OperationsRoute.routes(in: group)
                            Section(group.rawValue.isEmpty ? operationsCoreMenuHeader : group.rawValue) {
                                ForEach(routes) { route in
                                    Button {
                                        session.openOperations(route)
                                    } label: {
                                        Label(route.title, systemImage: route.systemImage)
                                    }
                                }
                            }
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: "square.grid.2x2")
                            Text("Sections")
                                .font(.subheadline.weight(.semibold))
                        }
                    }
                }
                sharedToolbarItems(includeBackForward: false)
            }
        }
    }

    @ViewBuilder
    private var phoneBooksTab: some View {
        NavigationStack {
            Group {
                if session.activeArea == .books {
                    primaryWebStage(hash: DeepLinkRouter.hash(for: .books(session.selectedBooksSection)))
                } else {
                    Color.clear
                }
            }
            .navigationTitle(session.selectedBooksSection.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Menu {
                        if session.canSwitchBooksCompany {
                            Section("Company") {
                                ForEach(session.booksCompanies) { company in
                                    Button {
                                        session.selectBooksCompany(slug: company.slug)
                                    } label: {
                                        if session.selectedBooksCompanySlug == company.slug {
                                            Label(company.displayName, systemImage: "checkmark")
                                        } else {
                                            Text(company.displayName)
                                        }
                                    }
                                }
                            }
                        }

                        Section(booksMenuSectionHeader) {
                            ForEach(BooksSection.allCases) { section in
                                Button {
                                    session.openBooks(section)
                                } label: {
                                    Label(section.title, systemImage: section.systemImage)
                                }
                            }
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: "books.vertical")
                            Text(session.selectedBooksCompany?.displayName ?? "Books")
                                .font(.subheadline.weight(.semibold))
                                .lineLimit(1)
                        }
                    }
                }
                sharedToolbarItems(includeBackForward: false)
            }
        }
    }

    // MARK: - Shared Stage & Toolbar

    @ViewBuilder
    private func primaryWebStage(hash: String) -> some View {
        if let controller = session.webController {
            VStack(spacing: 0) {
                if session.isOfflineMode {
                    HStack(spacing: 8) {
                        Label("Offline Mode · Local queue & cache active", systemImage: "wifi.slash")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.orange)
                        Spacer()
                        Button("Reconnect") {
                            Task { await session.retryReconnectFromOffline() }
                        }
                        .font(.caption.weight(.semibold))
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(Color.orange.opacity(0.12))
                    Divider()
                }
                if session.useWebFallbackForEngineering && session.activeArea == .engineering {
                    HStack {
                        Label("Viewing server web view", systemImage: "globe")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Spacer()
                        Button("Return to Native View") {
                            session.useWebFallbackForEngineering = false
                        }
                        .font(.caption.weight(.semibold))
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(Color(.secondarySystemBackground))
                    Divider()
                }
                WebWorkbenchView(
                    controller: controller,
                    targetHash: hash,
                    preferOfflineCache: session.isOfflineMode
                )
            }
        } else {
            ProgressView("Connecting to server…")
        }
    }

    @ToolbarContentBuilder
    private func sharedToolbarItems(includeBackForward: Bool) -> some ToolbarContent {
        if includeBackForward, let web = session.webController {
            ToolbarItemGroup(placement: .topBarLeading) {
                Button {
                    web.goBack()
                } label: {
                    Image(systemName: "chevron.backward")
                }
                .disabled(!web.canGoBack)

                Button {
                    web.goForward()
                } label: {
                    Image(systemName: "chevron.forward")
                }
                .disabled(!web.canGoForward)
            }
        }

        ToolbarItemGroup(placement: .topBarTrailing) {
            if session.activeArea == .books {
                Button {
                    session.isPresentingReceiptSheet = true
                } label: {
                    Image(systemName: "camera.viewfinder")
                }
                .accessibilityLabel("Attach Receipt")
            }

            Button {
                session.isPresentingExportsSheet = true
            } label: {
                ZStack(alignment: .topTrailing) {
                    Image(systemName: "arrow.down.doc")
                    if !session.exportedFiles.isEmpty {
                        Circle()
                            .fill(BomcadTheme.accent)
                            .frame(width: 8, height: 8)
                            .offset(x: 3, y: -3)
                    }
                }
            }
            .accessibilityLabel("Exports and Files")

            Menu {
                if let shareURL = session.currentShareURL {
                    ShareLink(item: shareURL, subject: Text("Bomcad · \(detailNavigationTitle)")) {
                        Label("Share View Link", systemImage: "square.and.arrow.up")
                    }
                }

                if session.isAreaAvailable(.books) {
                    Button {
                        session.isPresentingReceiptSheet = true
                    } label: {
                        Label("Attach Books Receipt…", systemImage: "camera.viewfinder")
                    }
                }

                Button {
                    Task {
                        await session.refreshAllContext()
                        session.webController?.reload()
                    }
                } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }

                Divider()

                Button {
                    session.isPresentingConnectionSheet = true
                } label: {
                    Label("Server & Session", systemImage: "server.rack")
                }
            } label: {
                Image(systemName: "ellipsis.circle")
            }
            .accessibilityLabel("Actions and Server Settings")
        }
    }

    @ViewBuilder
    private func toastBanner(_ message: String) -> some View {
        Text(message)
            .font(.footnote.weight(.medium))
            .foregroundStyle(.white)
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
            .background(Color.black.opacity(0.84), in: Capsule())
            .shadow(radius: 6, y: 3)
            .padding(.horizontal)
    }

    // MARK: - Computed Titles

    private var operationsCoreMenuHeader: String {
        let ws = session.contextTitle(for: .operations)
        if !session.canFilterOperationsCompanies,
           let single = session.effectiveCompanies.first
        {
            return "\(ws) · \(single.displayLabel)"
        }
        return ws
    }

    private var booksMenuSectionHeader: String {
        if !session.canSwitchBooksCompany,
           let single = session.selectedBooksCompany ?? session.booksCompanies.first
        {
            return single.displayName
        }
        return "Books Sections"
    }

    private var engineeringSectionTitle: String {
        if case .engineering(let loc) = session.destination {
            return loc.section.title
        }
        return EngineeringSection.parts.title
    }

    private var detailNavigationTitle: String {
        switch session.destination {
        case .engineering(let loc):
            if loc.section == .parts, let part = session.selectedPart {
                return "\(part.displayName) · \(session.selectedPartMode.title)"
            }
            return loc.section.title
        case .operations(let route):
            return route.title
        case .books(let section):
            if let company = session.selectedBooksCompany?.displayName {
                return "\(section.title) · \(company)"
            }
            return section.title
        }
    }

    private var isShowingPrimaryWebView: Bool {
        switch session.destination {
        case .engineering(let loc):
            return !loc.section.hasNativeView || session.useWebFallbackForEngineering
        case .operations, .books:
            return true
        }
    }
}
