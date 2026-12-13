import AppKit
import Design
import Engine
import SwiftUI

public struct BooksWorkspaceView: View {
    private let tab: TabModel
    private let showsSidebar: Bool
    private let onOpenPart3D: ((String, String) -> Void)?
    private let onOpenDeepLink: (@MainActor (String) -> Void)?
    @Environment(\.requests) private var injected
    @Environment(\.colorScheme) private var systemColorScheme
    @State private var model: BooksModel

    public init(
        tab: TabModel,
        model: BooksModel? = nil,
        showsSidebar: Bool = false,
        onOpenPart3D: ((String, String) -> Void)? = nil,
        onOpenDeepLink: (@MainActor (String) -> Void)? = nil
    ) {
        self.tab = tab
        self.showsSidebar = showsSidebar
        self.onOpenPart3D = onOpenPart3D
        self.onOpenDeepLink = onOpenDeepLink
        _model = State(initialValue: model ?? BooksModel(projectRoot: tab.project.root, requests: .engine(tab.engine)))
    }

    private var effectiveColorScheme: ColorScheme {
        model.appearance.colorScheme ?? systemColorScheme
    }

    public var body: some View {
        VStack(spacing: 0) {
            if model.vaultPath == nil {
                BooksCompanySetupView(model: model)
            } else {
                topBar
                Divider()
                banners
                if let summary = model.vaultSummary?.value {
                    WebAppHostView(
                        config: WebAppHostConfig(
                            area: .books,
                            route: model.section.route,
                            dataDir: summary.vaultPath,
                            tenantSlug: summary.meta.tenantSlug,
                            linkedProjectRoot: model.linkedProjectRoot,
                            dark: effectiveColorScheme == .dark,
                            density: model.density
                        ),
                        requests: injected ?? model.requests,
                        onNavigate: { model.syncRoute($0) },
                        onOpenDeepLink: { url in onOpenDeepLink?(url) },
                        onOpenPart: { part in
                            if let root = model.linkedProjectRoot, let onOpenPart3D {
                                onOpenPart3D(root, part)
                            } else {
                                tab.show(ViewSpec(view: "3d", name: part))
                            }
                        }
                    )
                    .id("\(summary.vaultPath)-\(model.reloadToken)")
                } else if model.isRefreshing || model.vaultSummary == nil {
                    ProgressView("Opening books…")
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ContentUnavailableView {
                        Label("Books unavailable", systemImage: "books.vertical")
                    } description: {
                        Text(model.errorBanner ?? "Check the selected company folder.")
                    } actions: {
                        Button("Try Again") { model.reloadWebApp() }
                        Button("Open Company…") { model.chooseCompany() }
                        Button("New Company…") { model.showingSetup = true }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .preferredColorScheme(model.appearance.colorScheme)
        .task {
            model.requests = injected ?? .engine(tab.engine)
            if let existing = model.vaultPath, !model.isRefreshing, model.vaultSummary?.value == nil {
                await model.openVault(path: existing)
            }
        }
        .sheet(isPresented: $model.showingSetup) {
            BooksCompanySetupView(model: model)
                .frame(width: 560, height: 420)
                .safeAreaInset(edge: .bottom, alignment: .trailing) {
                    Button("Cancel") { model.showingSetup = false }
                        .keyboardShortcut(.cancelAction)
                        .padding(16)
                }
        }
    }

    private var topBar: some View {
        HStack(spacing: 12) {
            if showsSidebar {
                Text(model.section.title).font(.title3.weight(.semibold))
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
            Spacer(minLength: 8)
            Button {
                model.reloadWebApp()
            } label: {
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
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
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

/// Minimal native folder grant & company provisioning sheet required by the macOS App Sandbox.
private struct BooksCompanySetupView: View {
    @Bindable var model: BooksModel
    @State private var legalName = ""
    @State private var companyCode = "US01"
    @State private var currency = "USD"
    @State private var linkProject = true
    @State private var creating = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            VStack(alignment: .leading, spacing: 6) {
                Text("Books").font(.title.weight(.semibold))
                Text("Keep each company’s books in its own private folder outside Git repositories.")
                    .foregroundStyle(.secondary)
            }

            Form {
                TextField("Company legal name", text: $legalName, prompt: Text("Acme Hardware LLC"))
                    .accessibilityIdentifier("books.onboarding.legalName")
                TextField("Company code", text: $companyCode, prompt: Text("US01"))
                    .accessibilityIdentifier("books.onboarding.companyCode")
                TextField("Currency", text: $currency, prompt: Text("USD"))
                if let linked = model.availableProjectRoot {
                    Toggle("Link to \((linked as NSString).lastPathComponent)", isOn: $linkProject)
                }
            }
            .formStyle(.grouped)

            if let errorMessage {
                Text(errorMessage)
                    .font(.callout)
                    .foregroundStyle(.red)
            }

            HStack(spacing: 10) {
                Button("Create Company Folder…") { createCompany() }
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.enamel)
                    .disabled(creating || legalName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .accessibilityIdentifier("books.onboarding.createButton")
                Button("Open Existing Company…") { model.chooseCompany() }
                    .accessibilityIdentifier("books.onboarding.openExisting")
            }
        }
        .padding(28)
        .frame(maxWidth: 580, maxHeight: .infinity, alignment: .topLeading)
    }

    private func createCompany() {
        let suggested = legalName
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "/", with: "-")
        guard let url = BooksVaultRegistry.chooseNewVaultFolder(
            suggestedName: suggested.isEmpty ? "My-Books-Company" : suggested
        ) else { return }
        creating = true
        errorMessage = nil
        Task {
            defer { creating = false }
            do {
                try await model.createCompanyVault(
                    at: url,
                    companyCode: companyCode,
                    legalName: legalName,
                    currency: currency,
                    linkCurrentProject: linkProject
                )
            } catch {
                errorMessage = String(describing: error)
            }
        }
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
                    LabeledContent("Tenant", value: summary.meta.tenantSlug)
                    if let folder = model.folderLabel {
                        Label(folder, systemImage: "folder").font(.callout).textSelection(.enabled)
                    }
                    if let project = model.linkedProjectRoot {
                        Label((project as NSString).abbreviatingWithTildeInPath, systemImage: "cube")
                            .help("Linked Engineering project")
                    }
                    Divider()
                    LabeledContent("Records", value: summary.eventCount.formatted())
                    LabeledContent("Transport", value: "In-process /api/v2")
                } else {
                    Text("Open a company to see its records and folder.").foregroundStyle(.secondary)
                }
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
