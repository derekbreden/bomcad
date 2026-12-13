import AppKit
import Design
import Engine
import SwiftUI

/// Top-level native Mac Books workspace mounted in a tab (`view == "books"`).
/// Connects strictly to the shared Rust Books operations via `books.*` FFI requests.
public struct BooksWorkspaceView: View {
    private let tab: TabModel
    @Environment(\.requests) private var injected
    @State private var model: BooksModel

    public init(tab: TabModel, model: BooksModel? = nil) {
        self.tab = tab
        _model = State(initialValue: model ?? BooksModel(projectRoot: tab.project.root, requests: .engine(tab.engine)))
    }

    public var body: some View {
        let metrics = model.density.metrics
        VStack(spacing: 0) {
            if model.vaultPath == nil {
                BooksOnboardingView(model: model)
            } else {
                topBar
                Divider()
                banners
                if model.dashboard == nil, model.errorBanner != nil {
                    ContentUnavailableView("Books unavailable", systemImage: "calendar.badge.exclamationmark",
                                           description: Text("Check the company and reporting date, then reload."))
                } else {
                    GeometryReader { pane in
                        ScrollView([.horizontal, .vertical]) {
                            Group {
                                switch model.section {
                                case .review:
                                    BooksReviewTab(model: model)
                                case .moneyOut:
                                    BooksMoneyOutTab(model: model)
                                case .moneyIn:
                                    BooksMoneyInTab(model: model)
                                case .builds:
                                    BooksBuildsMarginTab(model: model) { partId in
                                        tab.show(ViewSpec(view: "3d", name: partId))
                                    }
                                case .reconcile:
                                    BooksReconcileCloseTab(model: model)
                                }
                            }
                            .padding(metrics.pagePadding)
                            .frame(width: min(1240, max(640, pane.size.width)), alignment: .leading)
                        }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .environment(\.booksMetrics, metrics)
        .preferredColorScheme(model.appearance.colorScheme)
        .task {
            model.requests = injected ?? .engine(tab.engine)
            if let existing = model.vaultPath {
                await model.openVault(path: existing)
            }
        }
        .sheet(item: $model.presentedEvidence) { evidence in
            BooksEvidenceSheet(item: evidence)
        }
        .sheet(item: $model.pendingSignOff) { req in
            BooksSignOffSheet(request: req, actorName: $model.ownerActor) { actor, note in
                try await model.executePendingSignOff(actor: actor, note: note)
            }
        }
    }

    private func selectPeriod(_ day: String) {
        model.asOfDate = day
        Task { await model.refreshAll() }
    }

    private var topBar: some View {
        VStack(spacing: 8) {
            ViewThatFits(in: .horizontal) {
                HStack {
                    companyHeading
                    Spacer(minLength: 12)
                    periodControls
                }
                VStack(alignment: .leading, spacing: 6) {
                    companyHeading
                    periodControls
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 6) {
                    sectionButtons
                    Spacer(minLength: 8)
                    displayPickers
                }
                HStack(spacing: 6) {
                    sectionButtons
                    Spacer(minLength: 8)
                    displayMenu
                }
                HStack {
                    Picker("Section", selection: $model.section) {
                        ForEach(BooksSection.allCases) { section in
                            Label(section.title, systemImage: section.symbol).tag(section)
                        }
                    }
                    .labelsHidden()
                    .fixedSize()
                    Spacer()
                    displayMenu
                }
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(.background.secondary)
    }

    private var companyHeading: some View {
        let companyName = model.vaultSummary?.value?.meta.legalName ?? "Private Company Books"
        let companyCode = model.vaultSummary?.value?.meta.companyCode ?? ""
        return VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 8) {
                Text(companyName)
                    .font(.headline)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .layoutPriority(1)
                if !companyCode.isEmpty {
                    Text(companyCode)
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                        .fixedSize()
                }
                BooksStatusPill("Private SQLite", tone: .pass)
                if model.periodStatus == "closed" {
                    BooksStatusPill("Month Closed", tone: .pass)
                }
            }
            if let summary = model.vaultSummary?.value {
                Text("\(summary.eventCount) events · \(summary.attachmentCount) attachments · \(summary.meta.currency) · Sign-off: \(model.ownerActor)")
                    .font(.caption)
                    .numberRole()
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
        }
    }

    private var periodControls: some View {
        HStack(spacing: 8) {
            HStack(spacing: 6) {
                Menu("As of") {
                    Button("Today") { selectPeriod(BooksModel.todayISO()) }
                    if !model.activityMonthEnds.isEmpty {
                        Section("Months with activity") {
                            ForEach(model.activityMonthEnds, id: \.self) { day in
                                Button(day) { selectPeriod(day) }
                            }
                        }
                    }
                }
                .menuStyle(.borderlessButton)
                .fixedSize()
                .help("Choose a month from this company’s records")
                TextField("YYYY-MM-DD", text: $model.asOfDate)
                    .textFieldStyle(.roundedBorder)
                    .font(.callout.monospacedDigit())
                    .frame(width: 104)
                    .onSubmit { Task { await model.refreshAll() } }
            }

            Button {
                Task { await model.refreshAll() }
            } label: {
                if model.isRefreshing {
                    ProgressView().controlSize(.small)
                } else {
                    Image(systemName: "arrow.clockwise")
                }
            }
            .buttonStyle(.bordered)
            .help("Reload live SQLite ledger")

            Menu {
                if let path = model.vaultPath {
                    Button("Reveal Vault in Finder") {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
                    }
                }
                Button("Switch or Create Vault…") {
                    model.detachVault()
                }
            } label: {
                Image(systemName: "ellipsis.circle")
            }
            .menuStyle(.borderlessButton)
            .frame(width: 24)
        }
    }

    private var sectionButtons: some View {
        HStack(spacing: 6) {
            ForEach(BooksSection.allCases) { section in
                let selected = model.section == section
                Button {
                    model.section = section
                } label: {
                    Label(section.title, systemImage: section.symbol)
                        .font(.callout.weight(selected ? .semibold : .regular))
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(selected ? Palette.marine.opacity(0.16) : .clear, in: RoundedRectangle(cornerRadius: 7))
                        .foregroundStyle(selected ? Palette.marine : Color.primary)
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("books.tab.\(section.rawValue)")
            }
        }
    }

    private var displayPickers: some View {
        HStack(spacing: 6) {
            Picker("Density", selection: $model.density) {
                ForEach(BooksDensity.allCases) { d in
                    Text(d.label).tag(d)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(width: 168)

            Picker("Theme", selection: $model.appearance) {
                ForEach(BooksAppearance.allCases) { a in
                    Text(a.label).tag(a)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(width: 156)
        }
    }

    private var displayMenu: some View {
        Menu {
            Picker("Density", selection: $model.density) {
                ForEach(BooksDensity.allCases) { density in Text(density.label).tag(density) }
            }
            Picker("Theme", selection: $model.appearance) {
                ForEach(BooksAppearance.allCases) { appearance in Text(appearance.label).tag(appearance) }
            }
        } label: {
            Label("Display", systemImage: "slider.horizontal.3")
        }
        .labelStyle(.iconOnly)
        .menuStyle(.borderlessButton)
        .fixedSize()
        .help("Density and theme")
    }

    @ViewBuilder private var banners: some View {
        if let err = model.errorBanner {
            HStack(spacing: 8) {
                Image(systemName: "xmark.octagon.fill").foregroundStyle(Palette.fail)
                Text(err).font(.callout).foregroundStyle(Palette.fail).textSelection(.enabled)
                Spacer()
                Button("Dismiss") { model.errorBanner = nil }.buttonStyle(.borderless)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .background(Palette.fail.opacity(0.12))
        } else if let ok = model.statusBanner {
            HStack(spacing: 8) {
                Image(systemName: "checkmark.circle.fill").foregroundStyle(Palette.pass)
                Text(ok).font(.callout)
                Spacer()
                Button("Dismiss") { model.statusBanner = nil }.buttonStyle(.borderless)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 7)
            .background(Palette.pass.opacity(0.10))
        }
    }
}

/// Lightweight inspector shown if the user toggles the right-hand Details pane while in Books.
public struct BooksInspectorPane: View {
    private let tab: TabModel

    public init(tab: TabModel) {
        self.tab = tab
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("Bomcad Books")
                    .font(.headline)
                Text("Private small-business accounting runs on the same double-entry ledger (`bomcad-finance`) and FIFO/lot/serial inventory engine (`bomcad-ledger`) as Enterprise ERP.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)

                Divider()

                VStack(alignment: .leading, spacing: 6) {
                    Text("Privacy & Boundaries").font(.subheadline.weight(.semibold))
                    Label("Per-company private SQLite vault (0700/0600)", systemImage: "lock.shield")
                        .font(.caption)
                    Label("Never stored inside public Git CAD repos", systemImage: "folder.badge.person.crop")
                        .font(.caption)
                    Label("Every ledger mutation requires explicit sign-off", systemImage: "checkmark.seal")
                        .font(.caption)
                    Label("Evidence & PDFs open only when you choose", systemImage: "doc.text.magnifyingglass")
                        .font(.caption)
                }
                .foregroundStyle(.secondary)
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
