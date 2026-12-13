import SwiftUI
import BomcadMobileCore

enum PartsCatalogFilter: String, CaseIterable, Identifiable {
    case all = "All"
    case roots = "Roots"
    case assemblies = "Assemblies"
    case made = "Made"
    case bought = "Bought"
    case tools = "Tools"
    case models = "3D"
    case printable = "Print"

    var id: String { rawValue }
}

/// Native Engineering Parts catalog backed by live `GET /api/engineering`.
struct EngineeringPartsListView: View {
    @Environment(AppSession.self) private var session
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass

    var onSelectPart: (EngineeringPart) -> Void

    @State private var searchText = ""
    @State private var activeFilter: PartsCatalogFilter = .all

    private var manifest: EngineeringManifest? {
        session.engineeringManifest
    }

    private var filteredParts: [EngineeringPart] {
        guard let manifest else { return [] }
        let rootSet = Set(manifest.roots)
        let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()

        return manifest.parts.filter { part in
            let matchesFilter: Bool
            switch activeFilter {
            case .all: matchesFilter = true
            case .roots: matchesFilter = rootSet.contains(part.id)
            case .assemblies: matchesFilter = part.isAssembly
            case .made: matchesFilter = part.kind.lowercased() == "made"
            case .bought: matchesFilter = part.kind.lowercased() == "bought"
            case .tools: matchesFilter = part.kind.lowercased() == "tool"
            case .models: matchesFilter = part.hasModel
            case .printable: matchesFilter = part.print
            }
            guard matchesFilter else { return false }
            guard !query.isEmpty else { return true }
            return part.id.lowercased().contains(query)
                || part.displayName.lowercased().contains(query)
                || part.kind.lowercased().contains(query)
                || (part.description?.lowercased().contains(query) ?? false)
        }
    }

    var body: some View {
        Group {
            if session.isLoadingEngineering && manifest == nil {
                ProgressView("Loading Project Catalog…")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let error = session.engineeringError, manifest == nil {
                errorState(error)
            } else if let manifest {
                catalogList(manifest)
            } else {
                ContentUnavailableView(
                    "Project Not Loaded",
                    systemImage: "cube.transparent",
                    description: Text("Pull down or tap Refresh to read the Engineering catalog from your connected server.")
                )
            }
        }
        .searchable(text: $searchText, prompt: "Search parts by name, ID, or kind")
        .refreshable {
            await session.refreshEngineering()
        }
        .task {
            if session.engineeringManifest == nil && session.engineeringError == nil && !session.isLoadingEngineering {
                await session.refreshEngineering()
            }
        }
    }

    @ViewBuilder
    private func catalogList(_ manifest: EngineeringManifest) -> some View {
        let rootSet = Set(manifest.roots)
        let modelCount = manifest.parts.filter(\.hasModel).count
        let printCount = manifest.parts.filter(\.print).count

        List {
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    if horizontalSizeClass == .compact {
                        Text("\(WorkArea.engineering.contextCaption) · \(manifest.project)")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }

                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 8) {
                            StatusPill(
                                text: "\(manifest.parts.count) \(manifest.parts.count == 1 ? "part" : "parts")",
                                color: BomcadTheme.accent
                            )
                            if !manifest.roots.isEmpty {
                                StatusPill(text: "\(manifest.roots.count) roots", color: .secondary, systemImage: "square.stack.3d.up")
                            }
                            if modelCount > 0 {
                                StatusPill(text: "\(modelCount) 3D", color: .blue, systemImage: "view.3d")
                            }
                            if printCount > 0 {
                                StatusPill(text: "\(printCount) printable", color: .orange, systemImage: "printer")
                            }
                        }
                    }
                }
                .padding(.vertical, 4)

                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(PartsCatalogFilter.allCases) { filter in
                            let selected = activeFilter == filter
                            Button {
                                activeFilter = filter
                            } label: {
                                Text(filter.rawValue)
                                    .font(.caption.weight(selected ? .semibold : .medium))
                                    .padding(.horizontal, 11)
                                    .padding(.vertical, 6)
                                    .background(
                                        selected ? BomcadTheme.accent : Color(.secondarySystemFill),
                                        in: Capsule()
                                    )
                                    .foregroundStyle(selected ? .white : .primary)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(.vertical, 2)
                }
                .listRowInsets(EdgeInsets(top: 6, leading: 16, bottom: 6, trailing: 16))
            }

            Section {
                if filteredParts.isEmpty {
                    ContentUnavailableView(
                        "No Matching Parts",
                        systemImage: "magnifyingglass",
                        description: Text("Try a different search term or filter.")
                    )
                } else {
                    ForEach(filteredParts) { part in
                        Button {
                            onSelectPart(part)
                        } label: {
                            partRow(part, isRoot: rootSet.contains(part.id))
                        }
                        .tint(.primary)
                        .listRowBackground(
                            session.selectedPartID == part.id
                                ? BomcadTheme.accentSoft
                                : nil
                        )
                    }
                }
            } header: {
                Text("Parts (\(filteredParts.count))")
            }
        }
        .listStyle(.insetGrouped)
    }

    @ViewBuilder
    private func partRow(_ part: EngineeringPart, isRoot: Bool) -> some View {
        HStack(alignment: .top, spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .fill(BomcadTheme.partKindColor(part.kind).opacity(0.14))
                Image(systemName: iconForPart(part))
                    .font(.body.weight(.semibold))
                    .foregroundStyle(BomcadTheme.partKindColor(part.kind))
            }
            .frame(width: 36, height: 36)

            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(part.displayName)
                        .font(.body.weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(2)
                    if isRoot {
                        Text("Root")
                            .font(.caption2.weight(.semibold))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(BomcadTheme.accentSoft, in: Capsule())
                            .foregroundStyle(BomcadTheme.accent)
                    }
                }

                HStack(spacing: 6) {
                    Text(part.id)
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                    Text("·")
                        .foregroundStyle(.tertiary)
                    Text(part.kindTitle)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    if !part.bom.isEmpty {
                        Text("·")
                            .foregroundStyle(.tertiary)
                        Text("\(part.bom.count) BOM")
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.secondary)
                    }
                }

                if let desc = part.description, !desc.isEmpty {
                    Text(desc)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
            }

            Spacer(minLength: 4)

            VStack(alignment: .trailing, spacing: 6) {
                HStack(spacing: 6) {
                    if part.hasModel {
                        Image(systemName: "view.3d")
                            .font(.caption)
                            .foregroundStyle(BomcadTheme.accent)
                            .accessibilityLabel("3D Model Available")
                    }
                    if part.print {
                        Image(systemName: "printer.fill")
                            .font(.caption)
                            .foregroundStyle(.orange)
                            .accessibilityLabel("Print Preview Available")
                    }
                }
                Image(systemName: "chevron.right")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.tertiary)
            }
        }
        .padding(.vertical, 3)
    }

    @ViewBuilder
    private func errorState(_ error: BomcadAPIError) -> some View {
        ContentUnavailableView {
            Label(
                error.isPermissionDenied
                    ? "Engineering Access Restricted"
                    : (error.requiresSignIn ? "Sign In Required" : "Could Not Load Project"),
                systemImage: error.isPermissionDenied ? "lock.shield" : "exclamationmark.triangle"
            )
        } description: {
            Text(error.localizedDescription)
        } actions: {
            if error.requiresSignIn {
                Button("Open Server Sign-In") {
                    session.openOperations(.overview)
                }
                .buttonStyle(.borderedProminent)
                .tint(BomcadTheme.accent)
            }
            Button("Try Again") {
                Task { await session.refreshEngineering() }
            }
            .buttonStyle(.bordered)
        }
    }

    private func iconForPart(_ part: EngineeringPart) -> String {
        if part.isAssembly { return "square.stack.3d.up" }
        switch part.kind.lowercased() {
        case "made": return "cube"
        case "bought": return "shippingbox"
        case "tool": return "wrench.and.screwdriver"
        default: return "cube.transparent"
        }
    }
}
