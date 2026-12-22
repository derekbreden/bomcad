import SwiftUI
import BomcadMobileCore

/// Single-hierarchy sidebar matching Bomcad's top-left structure:
/// 1. Capability-gated Area switcher: Engineering, Operations, Books (chevron only when >1 area)
/// 2. Context block directly underneath: Project folder, Workspace, or Company (chevron only when >1 scope)
/// 3. Area destinations underneath
struct AreaSidebarView: View {
    @Environment(AppSession.self) private var session

    var onSelectionComplete: (() -> Void)? = nil

    var body: some View {
        List {
            areaAndContextSection
            destinationsSections
        }
        .listStyle(.sidebar)
        .navigationTitle("Bomcad")
        .navigationBarTitleDisplayMode(.inline)
    }

    // MARK: - Top-Left Area Switcher + Context Block

    @ViewBuilder
    private var areaAndContextSection: some View {
        Section {
            if session.canSwitchArea {
                Menu {
                    ForEach(session.availableAreas) { area in
                        Button {
                            session.switchArea(area)
                        } label: {
                            if session.activeArea == area {
                                Label(area.title, systemImage: "checkmark")
                            } else {
                                Label(area.title, systemImage: area.systemImage)
                            }
                        }
                    }
                } label: {
                    HStack(spacing: 10) {
                        BomcadBrandMark(size: 30)
                        Text(session.activeArea.title)
                            .font(.headline)
                            .foregroundStyle(.primary)
                            .lineLimit(1)
                        Spacer()
                        Image(systemName: "chevron.up.chevron.down")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                    }
                    .padding(.vertical, 4)
                }
                .buttonStyle(.plain)
            } else {
                HStack(spacing: 10) {
                    BomcadBrandMark(size: 30)
                    Text(session.activeArea.title)
                        .font(.headline)
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Spacer()
                }
                .padding(.vertical, 4)
            }

            contextCard
        }
    }

    @ViewBuilder
    private var contextCard: some View {
        switch session.activeArea {
        case .engineering:
            VStack(alignment: .leading, spacing: 4) {
                Text(WorkArea.engineering.contextCaption.uppercased())
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.secondary)
                Text(session.contextTitle(for: .engineering))
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(2)
                HStack(spacing: 6) {
                    Circle()
                        .fill(session.engineeringError == nil ? BomcadTheme.inRange : .orange)
                        .frame(width: 7, height: 7)
                    Text(session.contextSubtitle(for: .engineering))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .padding(.vertical, 3)

        case .operations:
            VStack(alignment: .leading, spacing: 6) {
                Text(WorkArea.operations.contextCaption.uppercased())
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.secondary)
                Text(session.contextTitle(for: .operations))
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(2)
                HStack(spacing: 6) {
                    Circle()
                        .fill(session.health?.isHealthy == true ? BomcadTheme.inRange : .orange)
                        .frame(width: 7, height: 7)
                    Text(session.contextSubtitle(for: .operations))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                if session.canFilterOperationsCompanies {
                    Picker("Company filter", selection: Binding(
                        get: { session.selectedEntityFilter },
                        set: { session.selectOperationsEntityFilter($0) }
                    )) {
                        Text("All companies").tag("")
                        ForEach(session.effectiveCompanies) { company in
                            Text(company.displayLabel).tag(company.code)
                        }
                    }
                    .pickerStyle(.menu)
                    .font(.caption)
                } else if let singleCompany = session.effectiveCompanies.first {
                    Text(singleCompany.displayLabel)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .padding(.vertical, 3)

        case .books:
            VStack(alignment: .leading, spacing: 6) {
                Text(WorkArea.books.contextCaption.uppercased())
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.secondary)

                if session.booksCompanies.isEmpty {
                    Text(session.booksError?.isPermissionDenied == true ? "Restricted access" : "No companies yet")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                } else if session.canSwitchBooksCompany {
                    Picker("Company", selection: Binding(
                        get: { session.selectedBooksCompanySlug ?? session.booksCompanies.first?.slug ?? "" },
                        set: { session.selectBooksCompany(slug: $0) }
                    )) {
                        ForEach(session.booksCompanies) { company in
                            Text(company.displayName).tag(company.slug)
                        }
                    }
                    .pickerStyle(.menu)
                    .font(.subheadline.weight(.semibold))
                } else if let singleCompany = session.selectedBooksCompany ?? session.booksCompanies.first {
                    Text(singleCompany.displayName)
                        .font(.subheadline.weight(.semibold))
                        .lineLimit(2)
                }

                if let detail = session.selectedBooksCompany?.detailSubtitle, !detail.isEmpty {
                    Text(detail)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                Button {
                    session.isPresentingReceiptSheet = true
                } label: {
                    Label("Attach Receipt…", systemImage: "camera.viewfinder")
                        .font(.caption.weight(.semibold))
                }
                .buttonStyle(.borderedProminent)
                .tint(BomcadTheme.accent)
                .controlSize(.small)
                .padding(.top, 2)
            }
            .padding(.vertical, 3)
        }
    }

    // MARK: - Area Destinations

    @ViewBuilder
    private var destinationsSections: some View {
        switch session.activeArea {
        case .engineering:
            Section("Destinations") {
                ForEach(EngineeringSection.allCases) { section in
                    let isSelected: Bool = {
                        if case .engineering(let loc) = session.destination {
                            return loc.section == section
                        }
                        return false
                    }()

                    Button {
                        session.openEngineering(section: section, preferWebFallback: false)
                        onSelectionComplete?()
                    } label: {
                        HStack {
                            Label(section.title, systemImage: section.systemImage)
                                .foregroundStyle(isSelected ? BomcadTheme.accent : .primary)
                                .fontWeight(isSelected ? .semibold : .regular)
                            Spacer()
                            if section == .parts, let count = session.engineeringManifest?.parts.count {
                                Text("\(count)")
                                    .font(.caption.monospacedDigit())
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                    .listRowBackground(isSelected ? BomcadTheme.accentSoft : nil)
                }
            }

        case .operations:
            ForEach(OperationsSectionGroup.allCases) { group in
                let routes = OperationsRoute.routes(in: group)
                Section(group.rawValue) {
                    ForEach(routes) { route in
                        let isSelected = session.destination == .operations(route)
                        Button {
                            session.openOperations(route)
                            onSelectionComplete?()
                        } label: {
                            Label(route.title, systemImage: route.systemImage)
                                .foregroundStyle(isSelected ? BomcadTheme.accent : .primary)
                                .fontWeight(isSelected ? .semibold : .regular)
                        }
                        .listRowBackground(isSelected ? BomcadTheme.accentSoft : nil)
                    }
                }
            }

        case .books:
            Section("Books") {
                ForEach(BooksSection.allCases) { section in
                    let isSelected = session.destination == .books(section)
                    Button {
                        session.openBooks(section)
                        onSelectionComplete?()
                    } label: {
                        Label(section.title, systemImage: section.systemImage)
                            .foregroundStyle(isSelected ? BomcadTheme.accent : .primary)
                            .fontWeight(isSelected ? .semibold : .regular)
                    }
                    .listRowBackground(isSelected ? BomcadTheme.accentSoft : nil)
                }
            }
        }
    }
}
