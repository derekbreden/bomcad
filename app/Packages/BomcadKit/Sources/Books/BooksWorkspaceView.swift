import Design
import Engine
import SwiftUI

public struct BooksWorkspaceView: View {
    private let tab: TabModel
    private let showsSidebar: Bool
    private let onOpenPart3D: ((String, String) -> Void)?
    @Environment(\.requests) private var injected
    @State private var model: BooksModel

    public init(
        tab: TabModel, model: BooksModel? = nil, showsSidebar: Bool = false,
        onOpenPart3D: ((String, String) -> Void)? = nil
    ) {
        self.tab = tab
        self.showsSidebar = showsSidebar
        self.onOpenPart3D = onOpenPart3D
        _model = State(initialValue: model ?? BooksModel(projectRoot: tab.project.root, requests: .engine(tab.engine)))
    }

    public var body: some View {
        VStack(spacing: 0) {
            if model.vaultPath == nil {
                BooksOnboardingView(model: model)
            } else {
                topBar
                Divider()
                banners
                if model.vaultSummary?.value != nil, model.dashboard != nil {
                    records
                        .id(model.vaultPath)
                } else if model.isRefreshing || model.vaultSummary == nil {
                    ProgressView("Opening books…")
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ContentUnavailableView {
                        Label("Books unavailable", systemImage: "books.vertical")
                    } description: {
                        Text("Check the company folder and reporting date.")
                    } actions: {
                        Button("Try Again") { reload() }
                        Button("Open Company…") { model.chooseCompany() }
                        Button("New Company…") { model.showingSetup = true }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .environment(\.booksMetrics, model.density.metrics)
        .preferredColorScheme(model.appearance.colorScheme)
        .task {
            model.requests = injected ?? .engine(tab.engine)
            if let existing = model.vaultPath, !model.isRefreshing {
                if model.vaultSummary?.value == nil {
                    await model.openVault(path: existing)
                } else {
                    await model.refreshAll()
                }
            }
        }
        .onDisappear {
            model.pendingSignOff = nil
            model.presentedEvidence = nil
        }
        .sheet(isPresented: $model.showingSetup) {
            BooksOnboardingView(model: model)
                .frame(width: 810, height: 550)
                .safeAreaInset(edge: .bottom, alignment: .trailing) {
                    Button("Cancel") { model.showingSetup = false }
                        .keyboardShortcut(.cancelAction)
                        .padding(16)
                }
        }
        .sheet(item: $model.presentedEvidence) { evidence in
            BooksEvidenceSheet(item: evidence)
        }
        .sheet(item: $model.pendingSignOff) { request in
            BooksSignOffSheet(
                request: request, actorName: $model.ownerActor,
                company: [model.companyName, model.companyDetail].compactMap { $0 }.joined(separator: " · "),
                folder: model.folderLabel
            ) { actor, note in
                try await model.executePendingSignOff(requestID: request.id, actor: actor, note: note)
            }
        }
    }

    private var records: some View {
        GeometryReader { pane in
            ScrollView([.horizontal, .vertical]) {
                Group {
                    switch model.section {
                    case .review: BooksReviewTab(model: model)
                    case .moneyOut: BooksMoneyOutTab(model: model)
                    case .moneyIn: BooksMoneyInTab(model: model)
                    case .reconcile: BooksReconcileCloseTab(model: model)
                    case .builds: BooksBuildsMarginTab(model: model, onOpenPart3D: inspectPart)
                    }
                }
                .padding(model.density.metrics.pagePadding)
                .frame(width: min(1240, max(640, pane.size.width)), alignment: .leading)
            }
            .id(model.section)
        }
    }

    private var inspectPart: ((String) -> Void)? {
        guard let project = model.linkedProjectRoot else { return nil }
        if let onOpenPart3D {
            return { part in onOpenPart3D(project, part) }
        }
        guard !model.isStandalone, project == FolderPath.standard(tab.project.root) else { return nil }
        return { part in tab.show(ViewSpec(view: "3d", name: part)) }
    }

    private func reload() {
        Task {
            if model.vaultSummary?.value == nil, let path = model.vaultPath {
                await model.openVault(path: path)
            } else {
                await model.refreshAll()
            }
        }
    }

    private var topBar: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 12) {
                heading
                Spacer(minLength: 8)
                tools
            }
            VStack(alignment: .leading, spacing: 8) {
                heading
                tools
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, model.density.metrics.pagePadding)
        .padding(.vertical, 12)
    }

    @ViewBuilder private var heading: some View {
        if showsSidebar {
            Text(model.section.title).font(.title2.weight(.semibold))
        } else {
            VStack(alignment: .leading, spacing: 3) {
                Picker("Books section", selection: $model.section) {
                    ForEach(BooksSection.allCases) { section in
                        Label(section.title, systemImage: section.symbol).tag(section)
                    }
                }
                .labelsHidden()
                .pickerStyle(.menu)
                .fixedSize()
                Menu {
                    CompanyActions(model: model)
                } label: {
                    Text([model.companyName, model.companyDetail].compactMap { $0 }.joined(separator: " · "))
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                .menuStyle(.borderlessButton)
                .help(model.folderLabel ?? model.companyName)
            }
        }
    }

    private var tools: some View {
        HStack(spacing: 8) {
            if model.periodStatus == "closed" || model.periodStatus == "soft_closed" {
                BooksStatusPill(model.periodStatus == "closed" ? "Month closed" : "Soft close", tone: .neutral)
            }
            ReportingDate(model: model)
                .disabled(model.vaultSummary?.value == nil)
            Button(action: reload) {
                if model.isRefreshing {
                    ProgressView().controlSize(.small)
                } else {
                    Image(systemName: "arrow.clockwise")
                }
            }
            .disabled(model.isRefreshing)
            .help("Reload company records")
            .accessibilityLabel("Reload company records")

            Menu {
                Picker("Density", selection: $model.density) {
                    ForEach(BooksDensity.allCases) { density in Text(density.label).tag(density) }
                }
                Picker("Appearance", selection: $model.appearance) {
                    ForEach(BooksAppearance.allCases) { appearance in Text(appearance.label).tag(appearance) }
                }
            } label: {
                Label("Display", systemImage: "slider.horizontal.3")
            }
            .labelStyle(.iconOnly)
            .fixedSize()
            .help("Density and appearance")
        }
    }

    @ViewBuilder private var banners: some View {
        if let message = model.errorBanner ?? model.statusBanner {
            let failed = model.errorBanner != nil
            let color = failed ? Palette.fail : Palette.pass
            HStack(spacing: 8) {
                Image(systemName: failed ? "xmark.octagon.fill" : "checkmark.circle.fill").foregroundStyle(color)
                Text(message).font(.callout).textSelection(.enabled)
                Spacer()
                Button("Dismiss") {
                    if failed { model.errorBanner = nil } else { model.statusBanner = nil }
                }
                .buttonStyle(.borderless)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .background(color.opacity(0.10))
        }
    }
}

private struct ReportingDate: View {
    let model: BooksModel
    @State private var draft = ""
    @FocusState private var editing: Bool

    private func select(_ date: String) {
        editing = false
        draft = date
        model.asOfDate = date
        Task { await model.refreshAll() }
    }

    var body: some View {
        HStack(spacing: 6) {
            Menu("As of") {
                Button("Today") { select(BooksModel.todayISO()) }
                if !model.activityMonthEnds.isEmpty {
                    Section("Months with activity") {
                        ForEach(model.activityMonthEnds, id: \.self) { day in
                            Button(day) { select(day) }
                        }
                    }
                }
            }
            .menuStyle(.borderlessButton)
            .fixedSize()
            .help("Choose a month from this company’s records")
            TextField("YYYY-MM-DD", text: $draft)
                .textFieldStyle(.roundedBorder)
                .font(.callout.monospacedDigit())
                .frame(width: 104)
                .focused($editing)
                .onChange(of: editing) { if !editing { draft = model.asOfDate } }
                .onChange(of: model.asOfDate, initial: true) { draft = model.asOfDate }
                .onSubmit { select(draft.trimmingCharacters(in: .whitespacesAndNewlines)) }
                .help("Enter a reporting date and press Return")
        }
        .id(model.vaultPath)
    }
}

public struct BooksInspectorPane: View {
    private let model: BooksModel

    public init(model: BooksModel) {
        self.model = model
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("Company details").font(.headline)
                if let summary = model.vaultSummary?.value {
                    Text(summary.meta.legalName).font(.body.weight(.medium))
                    if let detail = model.companyDetail { Text(detail).foregroundStyle(.secondary) }
                    if let folder = model.folderLabel {
                        Label(folder, systemImage: "folder").font(.callout).textSelection(.enabled)
                    }
                    if let project = model.linkedProjectRoot {
                        Label((project as NSString).abbreviatingWithTildeInPath, systemImage: "cube")
                            .help("Linked project")
                    }
                    Divider()
                    LabeledContent("Records", value: summary.eventCount.formatted())
                    LabeledContent("Attachments", value: summary.attachmentCount.formatted())
                    if !summary.providerBoundaries.liveMoneyConnected {
                        Label("No live bank connection", systemImage: "building.columns")
                    }
                    Text("Review and approve each posting before it changes this company’s books.")
                        .font(.callout).foregroundStyle(.secondary)
                } else {
                    Text("Open a company to see its records and folder.").foregroundStyle(.secondary)
                }
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
